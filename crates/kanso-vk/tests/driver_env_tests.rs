//! The flag file for a debug variable of the driver gives the first line of its text as the value.

use kanso_vk::driver_env::{driver_env_value, MAX_VALUE_LEN};

#[test]
fn the_first_line_is_the_value() {
    assert_eq!(driver_env_value(b"no_cbuf"), Some("no_cbuf"));
    assert_eq!(driver_env_value(b"no_cbuf\n"), Some("no_cbuf"));
    assert_eq!(driver_env_value(b"  no_cbuf,push_sync \r\nzero_memory\n"), Some("no_cbuf,push_sync"));
    assert_eq!(driver_env_value(b"full_cmd_flush\0\0\0"), Some("full_cmd_flush"));
}

#[test]
fn a_file_without_a_value_gives_none() {
    assert_eq!(driver_env_value(b""), None);
    assert_eq!(driver_env_value(b"\n"), None);
    assert_eq!(driver_env_value(b"   \nno_cbuf\n"), None);
}

#[test]
fn a_value_with_other_characters_gives_none() {
    assert_eq!(driver_env_value(b"no_cbuf push_sync"), None);
    assert_eq!(driver_env_value(b"NO_CBUF"), None);
    assert_eq!(driver_env_value(b"no_cbuf;x=1"), None);
    assert_eq!(driver_env_value(&[0xFF, 0xFE]), None);
}

#[test]
fn a_value_that_is_too_long_gives_none() {
    let long = [b'a'; MAX_VALUE_LEN + 1];
    assert_eq!(driver_env_value(&long), None);
    assert!(driver_env_value(&long[..MAX_VALUE_LEN]).is_some());
}
