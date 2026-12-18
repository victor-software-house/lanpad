//! Integration tests and facade re-export checks for `lanpad`.

mod cli;
mod clipboard;
mod common;
mod launchd;

use lanpad::focus::{FocusMachine, FocusOwner};
use lanpad::keymap::{KeymapMode, hid, translate_usage};
use lanpad::protocol::{Decode as _, Encode as _, PROTOCOL_VERSION, PadSize, Screen, Setup};
use lanpad::session::DEFAULT_PORT;
use lanpad::topology::Edge;

#[test]
fn facade_reexports_protocol_focus_keymap_topology_and_session() {
    let machine = FocusMachine::new();
    assert_eq!(machine.focus(), FocusOwner::Mac);
    assert_eq!(DEFAULT_PORT, 24809);
    assert_eq!(Edge::Top.opposite(), Edge::Bottom);
    assert_eq!(
        translate_usage(KeymapMode::SmartMac, hid::KEY_LGUI),
        hid::KEY_LCTRL
    );
    let setup = Setup::Hello {
        version: PROTOCOL_VERSION,
        screen: Screen {
            width: 1920,
            height: 1080,
        },
        pad: PadSize {
            width: 1200,
            height: 800,
        },
    };
    assert_eq!(Setup::decode(&setup.to_bytes()), Ok(setup));
}
