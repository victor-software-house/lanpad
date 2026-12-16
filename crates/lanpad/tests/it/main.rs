//! Facade re-export tests for `lanpad`.

use lanpad::focus::{FocusMachine, FocusOwner};
use lanpad::protocol::{Decode as _, Encode as _, PROTOCOL_VERSION, PadSize, Screen, Setup};
use lanpad::session::DEFAULT_PORT;

#[test]
fn facade_reexports_protocol_focus_and_session() {
    let machine = FocusMachine::new();
    assert_eq!(machine.focus(), FocusOwner::Mac);
    assert_eq!(DEFAULT_PORT, 24809);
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
