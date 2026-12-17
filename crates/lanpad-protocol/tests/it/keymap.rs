use std::str::FromStr as _;

use lanpad_protocol::keymap::{
    KeymapMode, ScanCode, hid, hid_to_ps2_scancode, mac_keycode_to_hid, translate_usage,
};

#[test]
fn keymap_mode_parse_display_and_translate() {
    assert_eq!(KeymapMode::from_str("smart"), Ok(KeymapMode::SmartMac));
    assert_eq!(KeymapMode::from_str("smart_mac"), Ok(KeymapMode::SmartMac));
    assert_eq!(KeymapMode::from_str("RAW"), Ok(KeymapMode::Raw));
    assert_eq!(KeymapMode::SmartMac.to_string(), "smart");
    assert_eq!(KeymapMode::Raw.to_string(), "raw");

    let err = KeymapMode::from_str("unknown");
    assert_eq!(
        err.err().map(|e| e.to_string()),
        Some(String::from(
            "invalid keymap mode 'unknown'; expected smart or raw"
        ))
    );

    assert_eq!(
        translate_usage(KeymapMode::SmartMac, hid::KEY_LGUI),
        hid::KEY_LCTRL
    );
    assert_eq!(
        translate_usage(KeymapMode::SmartMac, hid::KEY_RGUI),
        hid::KEY_RCTRL
    );
    assert_eq!(
        translate_usage(KeymapMode::SmartMac, hid::KEY_LCTRL),
        hid::KEY_LGUI
    );
    assert_eq!(
        translate_usage(KeymapMode::SmartMac, hid::KEY_RCTRL),
        hid::KEY_RGUI
    );
    assert_eq!(
        translate_usage(KeymapMode::SmartMac, hid::KEY_C),
        hid::KEY_C
    );
    assert_eq!(
        translate_usage(KeymapMode::Raw, hid::KEY_LGUI),
        hid::KEY_LGUI
    );
}

#[test]
fn mac_keycode_and_ps2_scancode_mappings() {
    assert_eq!(mac_keycode_to_hid(0), Some(0x04));
    assert_eq!(mac_keycode_to_hid(8), Some(hid::KEY_C));
    assert_eq!(mac_keycode_to_hid(53), Some(hid::KEY_ESCAPE));
    assert_eq!(mac_keycode_to_hid(126), Some(0x52));
    assert_eq!(mac_keycode_to_hid(999), None);

    assert_eq!(
        hid_to_ps2_scancode(0x04),
        Some(ScanCode {
            code: 0x1e,
            extended: false
        })
    );
    assert_eq!(
        hid_to_ps2_scancode(hid::KEY_LGUI),
        Some(ScanCode {
            code: 0x5b,
            extended: true
        })
    );
    assert_eq!(
        hid_to_ps2_scancode(hid::KEY_RALT),
        Some(ScanCode {
            code: 0x38,
            extended: true
        })
    );
    assert_eq!(hid_to_ps2_scancode(0xffff), None);
}
