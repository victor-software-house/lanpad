use lanpad_protocol::focus::ReceiverState;
use lanpad_protocol::protocol::{ConnectionId, PROTOCOL_VERSION, Setup, StreamMessage};
use tokio::runtime::Builder as RuntimeBuilder;
use tokio::time::Instant;

use super::{InputInjector, ReceiverConfig, ShutdownSignal};
use crate::error::SessionError;
use crate::identity::{Identity, PublicKey};
use crate::session::{
    ContactChannel, ControlReceiver, ControlSender, Server, Session, SessionParts,
};

/// Drives one connected receiver [`Session`], releasing all held input on
/// leave, disconnect, or shutdown.
///
/// # Errors
///
/// Returns [`SessionError`] if handshake reading or stream I/O fails.
pub async fn run_receiver_session(
    mut session: Session,
    conn_id: ConnectionId,
    state: &mut ReceiverState,
    injector: &mut impl InputInjector,
    config: &ReceiverConfig,
    shutdown: &mut ShutdownSignal,
) -> Result<(), SessionError> {
    let setup = session.recv_setup().await?;
    let Setup::Hello {
        version,
        screen,
        pad,
    } = setup;
    if version != PROTOCOL_VERSION {
        session.close();
        return Err(SessionError::InvalidConfig("unsupported protocol version"));
    }
    injector.configure_peer(screen, pad);

    let SessionParts {
        contacts,
        mut control_tx,
        mut control_rx,
    } = session.split();

    let connect_effects = state.on_connect(conn_id);
    if connect_effects.release_all {
        injector.ensure_active_desktop();
        injector.release_all();
    }

    let res = drive_receiver(
        conn_id,
        state,
        injector,
        config,
        shutdown,
        &contacts,
        &mut control_tx,
        &mut control_rx,
    )
    .await;

    let _ = state.on_connection_lost();
    injector.ensure_active_desktop();
    injector.release_all();
    contacts.close();
    res
}

#[expect(
    clippy::too_many_arguments,
    reason = "session halves and state refs stay explicit without boxing"
)]
async fn drive_receiver(
    conn_id: ConnectionId,
    state: &mut ReceiverState,
    injector: &mut impl InputInjector,
    config: &ReceiverConfig,
    shutdown: &mut ShutdownSignal,
    contacts: &ContactChannel,
    control_tx: &mut ControlSender,
    control_rx: &mut ControlReceiver,
) -> Result<(), SessionError> {
    let started = Instant::now();
    loop {
        if shutdown.is_triggered() {
            return Ok(());
        }
        tokio::select! {
            () = shutdown.wait() => {
                return Ok(());
            }
            stream_res = control_rx.recv_stream() => {
                let Ok(msg) = stream_res else { return Ok(()) };
                if let StreamMessage::Enter { epoch: _, edge_pos } = msg {
                    injector.ensure_active_desktop();
                    injector.warp_to_entry(config.return_edge, edge_pos);
                }
                let recv_at_us = elapsed_us(started);
                let effects = state.on_stream(conn_id, msg, recv_at_us);
                injector.ensure_active_desktop();
                injector.apply(&effects);
                maybe_send_return(state, injector, config, control_tx).await?;
            }
            dgram_res = contacts.recv_frame() => {
                match dgram_res {
                    Ok(frame) => {
                        let effects = state.on_datagram(conn_id, frame);
                        injector.ensure_active_desktop();
                        injector.apply(&effects);
                        maybe_send_return(state, injector, config, control_tx).await?;
                    }
                    Err(SessionError::Codec(_)) => {}
                    Err(_) => return Ok(()),
                }
            }
        }
    }
}

async fn maybe_send_return(
    state: &ReceiverState,
    injector: &mut impl InputInjector,
    config: &ReceiverConfig,
    control_tx: &mut ControlSender,
) -> Result<(), SessionError> {
    if state.active_epoch().is_some()
        && let Some(edge_pos) = injector.poll_return_edge(config.return_edge)
        && let Some(req) = state.request_return(edge_pos)
    {
        control_tx.send_return(&req).await?;
    }
    Ok(())
}

fn elapsed_us(started: Instant) -> u64 {
    u64::try_from(started.elapsed().as_micros()).unwrap_or(u64::MAX)
}

/// Binds a Quick UDP Internet Connections (QUIC) server on `config.bind_addr`
/// and serves paired sender sessions until `shutdown` triggers.
///
/// # Errors
///
/// Returns [`SessionError`] if binding the server fails or `trusted` is empty.
pub async fn run_receiver_loop(
    me: Identity,
    trusted: Vec<PublicKey>,
    config: ReceiverConfig,
    injector: &mut impl InputInjector,
    mut shutdown: ShutdownSignal,
) -> Result<(), SessionError> {
    let mut server = Server::bind(config.bind_addr, &me, &trusted, config.session)?;
    let mut state = ReceiverState::with_max_key_age_us(config.max_key_age_us);
    let mut next_conn: ConnectionId = 1;

    loop {
        if shutdown.is_triggered() {
            break;
        }
        let accepted = tokio::select! {
            () = shutdown.wait() => break,
            res = server.accept() => res,
        };
        let Ok(session) = accepted else {
            break;
        };
        let conn_id = next_conn;
        next_conn = next_conn.saturating_add(1);
        let _ = run_receiver_session(
            session,
            conn_id,
            &mut state,
            injector,
            &config,
            &mut shutdown,
        )
        .await;
    }

    injector.ensure_active_desktop();
    injector.release_all();
    server.close();
    Ok(())
}

/// Runs [`run_receiver_loop`] on an internal multi-threaded Tokio runtime for
/// non-async binary crates.
///
/// # Errors
///
/// Returns [`SessionError`] if building the runtime or binding the server
/// fails.
pub fn run_receiver_blocking(
    me: Identity,
    trusted: Vec<PublicKey>,
    config: ReceiverConfig,
    injector: &mut impl InputInjector,
    shutdown: ShutdownSignal,
) -> Result<(), SessionError> {
    let rt = RuntimeBuilder::new_multi_thread().enable_all().build()?;
    rt.block_on(run_receiver_loop(me, trusted, config, injector, shutdown))
}
