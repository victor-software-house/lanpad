use std::io;
use std::pin::pin;
use std::time::Duration;

use lanpad_protocol::focus::{CursorAction, Effects, FocusEvent, FocusMachine, FocusOwner};
use lanpad_protocol::keymap::{KeymapMode, translate_usage};
use lanpad_protocol::protocol::{Buttons, KeyEvent, PROTOCOL_VERSION, Setup};
use lanpad_protocol::topology::Edge;
use tokio::runtime::Builder as RuntimeBuilder;
use tokio::sync::mpsc;
use tokio::sync::mpsc::error::TryRecvError;
use tokio::task::JoinSet;
use tokio::time::{Instant, MissedTickBehavior, interval, sleep, sleep_until};

use super::{
    BULK_INBOX_CAPACITY, CLIPBOARD_OUTBOUND_CAPACITY, CLIPBOARD_POLL_INTERVAL, CaptureInput,
    CaptureReceiver, ClipboardTx, CursorControl, SenderConfig, ShutdownSignal, spawn_bulk_send,
    spawn_clipboard_send,
};
use crate::error::SessionError;
use crate::identity::Identity;
use crate::session::{
    ContactChannel, ControlReceiver, ControlSender, Session, SessionParts, connect_with_config,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SessionExit {
    Shutdown,
    ReconnectNow,
    Disconnected,
}

/// Drives one connected sender [`Session`] until disconnect, link change, or
/// shutdown.
///
/// # Errors
///
/// Returns [`SessionError`] if setup exchange or stream communication fails.
pub async fn run_sender_session(
    mut session: Session,
    focus: &mut FocusMachine,
    capture: &mut CaptureReceiver,
    cursor: &mut impl CursorControl,
    config: &SenderConfig,
    shutdown: &mut ShutdownSignal,
) -> Result<(), SessionError> {
    let hello = Setup::Hello {
        version: PROTOCOL_VERSION,
        screen: cursor.primary_screen(),
        pad: cursor.pad_size(),
    };
    session.send_setup(&hello).await?;

    let SessionParts {
        contacts,
        mut control_tx,
        mut control_rx,
    } = session.split();

    let exit = run_sender_connected(
        focus,
        capture,
        cursor,
        config,
        shutdown,
        &contacts,
        &mut control_tx,
        &mut control_rx,
    )
    .await;

    let lost_effects = focus.on(FocusEvent::ConnectionLost);
    apply_cursor_action(lost_effects.cursor, cursor, config.shared_edge);
    contacts.close();

    match exit {
        Ok(SessionExit::Shutdown | SessionExit::Disconnected) => Ok(()),
        Ok(SessionExit::ReconnectNow) => Err(SessionError::Io(io::Error::new(
            io::ErrorKind::ConnectionReset,
            "local network link changed",
        ))),
        Err(err) => Err(err),
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "session halves and state refs stay explicit without boxing"
)]
async fn run_sender_connected(
    focus: &mut FocusMachine,
    capture: &mut CaptureReceiver,
    cursor: &mut impl CursorControl,
    config: &SenderConfig,
    shutdown: &mut ShutdownSignal,
    contacts: &ContactChannel,
    control_tx: &mut ControlSender,
    control_rx: &mut ControlReceiver,
) -> Result<SessionExit, SessionError> {
    let _ = focus.on(FocusEvent::Connect);
    let Some(conn_id) = focus.conn() else {
        return Err(SessionError::InvalidConfig(
            "focus machine failed to record active connection",
        ));
    };

    let started = Instant::now();
    let mut last_buttons = Buttons::EMPTY;
    let mut settle_deadline: Option<Instant> = None;
    let settle_timer = pin!(sleep_until(Instant::now() + config.settle_repeat_window));
    let mut bulk_inbox = contacts.spawn_bulk_inbox(BULK_INBOX_CAPACITY);
    let mut bulk_sends = JoinSet::new();
    let (clip_tx, mut clip_rx) = mpsc::channel::<Vec<u8>>(CLIPBOARD_OUTBOUND_CAPACITY);
    cursor.attach_clipboard_tx(ClipboardTx::new(clip_tx));
    let mut clip_tick = interval(CLIPBOARD_POLL_INTERVAL);
    clip_tick.set_missed_tick_behavior(MissedTickBehavior::Delay);

    let mut settle_timer_pin = settle_timer;
    let exit_result = loop {
        if shutdown.is_triggered() {
            break Ok(SessionExit::Shutdown);
        }
        tokio::select! {
            () = shutdown.wait() => {
                break Ok(SessionExit::Shutdown);
            }
            maybe_input = capture.recv() => {
                let Some(input) = maybe_input else {
                    break Ok(SessionExit::Shutdown);
                };
                if matches!(input, CaptureInput::EdgeCrossed { edge_pos: _ }) {
                    spawn_clipboard_send(contacts, || cursor.poll_clipboard(), &mut bulk_sends);
                }
                match handle_capture_input(
                    input,
                    focus,
                    cursor,
                    config,
                    contacts,
                    control_tx,
                    &mut last_buttons,
                ).await {
                    Ok(InputOutcome::Continue { arm_settle: true }) => {
                        let now = Instant::now();
                        settle_deadline = Some(now + config.settle_repeat_window);
                        settle_timer_pin.as_mut().reset(now + config.settle_repeat_interval);
                    }
                    Ok(InputOutcome::Continue { arm_settle: false }) => {}
                    Ok(InputOutcome::Exit(reason)) => break Ok(reason),
                    Err(err) => break Err(err),
                }
            }
            ret = control_rx.recv_return() => {
                match ret {
                    Ok(request) => {
                        let effects = focus.on(FocusEvent::ReturnRequested { conn: conn_id, request });
                        if let Err(err) = apply_effects(&effects, control_tx, contacts, cursor, config.shared_edge).await {
                            break Err(err);
                        }
                        if focus.focus() == FocusOwner::Mac {
                            settle_deadline = None;
                        }
                    }
                    Err(_) => break Ok(SessionExit::Disconnected),
                }
            }
            Some(bytes) = bulk_inbox.recv() => {
                cursor.apply_clipboard(&bytes);
            }
            Some(bytes) = clip_rx.recv() => {
                spawn_bulk_send(contacts, bytes, &mut bulk_sends);
            }
            _ = clip_tick.tick() => {
                spawn_clipboard_send(contacts, || cursor.poll_clipboard(), &mut bulk_sends);
            }
            () = &mut settle_timer_pin, if settle_deadline.is_some() => {
                let now = Instant::now();
                let still_active = settle_deadline.is_some_and(|dl| now <= dl)
                    && focus.focus() == FocusOwner::Pc;
                if still_active {
                    let at_us = elapsed_us(started);
                    let effects = focus.on(FocusEvent::SendSnapshot {
                        at_us,
                        buttons: last_buttons,
                    });
                    if let Err(err) = apply_effects(&effects, control_tx, contacts, cursor, config.shared_edge).await {
                        break Err(err);
                    }
                    settle_timer_pin.as_mut().reset(now + config.settle_repeat_interval);
                } else {
                    settle_deadline = None;
                }
            }
        }
    };
    cursor.detach_clipboard_tx();
    bulk_inbox.close();
    bulk_sends.abort_all();
    exit_result
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InputOutcome {
    Continue { arm_settle: bool },
    Exit(SessionExit),
}

async fn handle_capture_input(
    input: CaptureInput,
    focus: &mut FocusMachine,
    cursor: &mut impl CursorControl,
    config: &SenderConfig,
    contacts: &ContactChannel,
    control_tx: &mut ControlSender,
    last_buttons: &mut Buttons,
) -> Result<InputOutcome, SessionError> {
    match input {
        CaptureInput::Shutdown => Ok(InputOutcome::Exit(SessionExit::Shutdown)),
        CaptureInput::LinkChanged => Ok(InputOutcome::Exit(SessionExit::ReconnectNow)),
        CaptureInput::EdgeCrossed { edge_pos } => {
            let effects = focus.on(FocusEvent::EdgeCrossed { edge_pos });
            apply_effects(&effects, control_tx, contacts, cursor, config.shared_edge).await?;
            Ok(InputOutcome::Continue { arm_settle: false })
        }
        CaptureInput::ReleaseGesture => {
            let effects = focus.on(FocusEvent::ReleaseGesture);
            apply_effects(&effects, control_tx, contacts, cursor, config.shared_edge).await?;
            Ok(InputOutcome::Continue { arm_settle: false })
        }
        CaptureInput::Key(raw_key) => {
            let translated = translate_key(config.keymap, raw_key);
            let effects = focus.on(FocusEvent::Key(translated));
            apply_effects(&effects, control_tx, contacts, cursor, config.shared_edge).await?;
            Ok(InputOutcome::Continue { arm_settle: false })
        }
        CaptureInput::Button {
            button,
            state,
            at_us,
        } => {
            let effects = focus.on(FocusEvent::Button {
                button,
                pressed: state.is_pressed(),
                at_us,
            });
            apply_effects(&effects, control_tx, contacts, cursor, config.shared_edge).await?;
            Ok(InputOutcome::Continue { arm_settle: false })
        }
        CaptureInput::PointerMove { dx, dy, at_us } => {
            let effects = focus.on(FocusEvent::PointerMove { dx, dy, at_us });
            apply_effects(&effects, control_tx, contacts, cursor, config.shared_edge).await?;
            Ok(InputOutcome::Continue { arm_settle: false })
        }
        CaptureInput::Wheel { dx, dy, at_us } => {
            let effects = focus.on(FocusEvent::Wheel { dx, dy, at_us });
            apply_effects(&effects, control_tx, contacts, cursor, config.shared_edge).await?;
            Ok(InputOutcome::Continue { arm_settle: false })
        }
        CaptureInput::Contacts {
            contacts: fingers,
            buttons,
            at_us,
        } => {
            *last_buttons = buttons;
            let _ = focus.on(FocusEvent::ContactsChanged(fingers));
            let effects = focus.on(FocusEvent::SendSnapshot { at_us, buttons });
            apply_effects(&effects, control_tx, contacts, cursor, config.shared_edge).await?;
            Ok(InputOutcome::Continue { arm_settle: true })
        }
    }
}

const fn translate_key(mode: KeymapMode, key: KeyEvent) -> KeyEvent {
    match key {
        KeyEvent::Down { usage, at_us } => KeyEvent::Down {
            usage: translate_usage(mode, usage),
            at_us,
        },
        KeyEvent::Up { usage, at_us } => KeyEvent::Up {
            usage: translate_usage(mode, usage),
            at_us,
        },
    }
}

async fn apply_effects(
    effects: &Effects,
    control_tx: &mut ControlSender,
    contacts: &ContactChannel,
    cursor: &mut impl CursorControl,
    shared_edge: Edge,
) -> Result<(), SessionError> {
    if let Some(msg) = &effects.stream {
        control_tx.send_stream(msg).await?;
    }
    if let Some(frame) = &effects.dgram {
        let _ = contacts.send_frame(frame);
    }
    apply_cursor_action(effects.cursor, cursor, shared_edge);
    Ok(())
}

fn apply_cursor_action(
    action: Option<CursorAction>,
    cursor: &mut impl CursorControl,
    shared_edge: Edge,
) {
    match action {
        Some(CursorAction::HideAndDissociate) => cursor.hide_and_dissociate(),
        Some(CursorAction::Show) => cursor.show(),
        Some(CursorAction::WarpAndShow { edge_pos }) => cursor.warp_and_show(shared_edge, edge_pos),
        None => {}
    }
}

fn elapsed_us(started: Instant) -> u64 {
    u64::try_from(started.elapsed().as_micros()).unwrap_or(u64::MAX)
}

/// Connects to `config.peer` and runs sender sessions until shutdown.
/// Drops stale inputs queued while offline.
///
/// # Errors
///
/// Returns [`SessionError`] if socket or key setup fails.
pub async fn run_sender_loop(
    me: Identity,
    config: SenderConfig,
    capture: &mut CaptureReceiver,
    cursor: &mut impl CursorControl,
    mut shutdown: ShutdownSignal,
) -> Result<(), SessionError> {
    let mut focus = FocusMachine::new();
    let mut backoff = config.reconnect_min;

    loop {
        if shutdown.is_triggered() {
            return Ok(());
        }
        if drain_queued_inputs(capture) {
            return Ok(());
        }

        let connected = tokio::select! {
            () = shutdown.wait() => return Ok(()),
            drained = wait_while_connecting(me.clone(), config, capture) => drained,
        };

        match connected {
            ConnectOutcome::Connected(session) => {
                backoff = config.reconnect_min;
                let _ = run_sender_session(
                    *session,
                    &mut focus,
                    capture,
                    cursor,
                    &config,
                    &mut shutdown,
                )
                .await;
            }
            ConnectOutcome::Shutdown => return Ok(()),
            ConnectOutcome::Failed => {}
        }

        if shutdown.is_triggered() {
            return Ok(());
        }

        if !sleep_or_link_change(backoff, capture, &mut shutdown).await {
            return Ok(());
        }
        backoff = (backoff.saturating_mul(2)).min(config.reconnect_max);
    }
}

enum ConnectOutcome {
    Connected(Box<Session>),
    Failed,
    Shutdown,
}

async fn wait_while_connecting(
    me: Identity,
    config: SenderConfig,
    capture: &mut CaptureReceiver,
) -> ConnectOutcome {
    let connect_fut = connect_with_config(&me, &config.peer, config.session);
    tokio::pin!(connect_fut);
    loop {
        tokio::select! {
            res = &mut connect_fut => {
                return res.map_or(ConnectOutcome::Failed, |session| {
                    ConnectOutcome::Connected(Box::new(session))
                });
            }
            maybe_input = capture.recv() => {
                match maybe_input {
                    None | Some(CaptureInput::Shutdown) => return ConnectOutcome::Shutdown,
                    Some(_) => {}
                }
            }
        }
    }
}

async fn sleep_or_link_change(
    delay: Duration,
    capture: &mut CaptureReceiver,
    shutdown: &mut ShutdownSignal,
) -> bool {
    let timer = sleep(delay);
    tokio::pin!(timer);
    loop {
        tokio::select! {
            () = shutdown.wait() => return false,
            () = &mut timer => return true,
            maybe_input = capture.recv() => {
                match maybe_input {
                    None | Some(CaptureInput::Shutdown) => return false,
                    Some(CaptureInput::LinkChanged) => return true,
                    Some(_) => {}
                }
            }
        }
    }
}

fn drain_queued_inputs(capture: &mut CaptureReceiver) -> bool {
    loop {
        match capture.try_recv() {
            Ok(CaptureInput::Shutdown) | Err(TryRecvError::Disconnected) => return true,
            Ok(_) => {}
            Err(TryRecvError::Empty) => return false,
        }
    }
}

/// Runs [`run_sender_loop`] on a local Tokio runtime.
///
/// # Errors
///
/// Returns [`SessionError`] if runtime start or the sender loop fails.
pub fn run_sender_blocking(
    me: Identity,
    config: SenderConfig,
    mut capture: CaptureReceiver,
    cursor: &mut impl CursorControl,
    shutdown: ShutdownSignal,
) -> Result<(), SessionError> {
    let rt = RuntimeBuilder::new_multi_thread().enable_all().build()?;
    rt.block_on(run_sender_loop(me, config, &mut capture, cursor, shutdown))
}
