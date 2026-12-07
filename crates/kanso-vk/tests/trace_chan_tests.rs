use kanso_vk::trace_chan::{parse_mask, unknown_names, Channel};

#[test]
fn names_round_trip() {
    for (i, c) in Channel::ALL.iter().enumerate() {
        assert_eq!(c.bit(), 1 << i);
        assert_eq!(Channel::from_name(c.name()), Some(*c));
        assert_eq!(Channel::from_name(&c.name().to_ascii_uppercase()), Some(*c));
    }
    assert_eq!(Channel::from_name("nope"), None);
    assert_eq!(Channel::from_name("all"), None);
}

#[test]
fn separators_and_comments() {
    let (m, u) = parse_mask("thread, lock\nsvc # fs\n# draw\n\n  nvn\t,shader");
    assert_eq!(u, 0);
    assert_eq!(
        m,
        Channel::Thread.bit()
            | Channel::Lock.bit()
            | Channel::Svc.bit()
            | Channel::Nvn.bit()
            | Channel::Shader.bit()
    );
}

#[test]
fn all_and_minus() {
    assert_eq!(parse_mask("all"), (Channel::ALL_MASK, 0));
    assert_eq!(
        parse_mask("ALL,-Draw"),
        (Channel::ALL_MASK & !Channel::Draw.bit(), 0)
    );
    // Order matters: removing before adding has no effect.
    assert_eq!(parse_mask("-draw,draw").0, Channel::Draw.bit());
    assert_eq!(parse_mask("all -all").0, 0);
}

#[test]
fn unknown_names_are_counted() {
    let text = "thread bogus -other lock # more";
    assert_eq!(
        parse_mask(text),
        (Channel::Thread.bit() | Channel::Lock.bit(), 2)
    );
    let v: Vec<&str> = unknown_names(text).collect();
    assert_eq!(v, ["bogus", "other"]);
}

#[test]
fn byte_order_mark_and_crlf() {
    assert_eq!(
        parse_mask("\u{feff}thread\r\nfs\r\n"),
        (Channel::Thread.bit() | Channel::Fs.bit(), 0)
    );
}

#[test]
fn empty_and_lone_minus() {
    assert_eq!(parse_mask(""), (0, 0));
    assert_eq!(parse_mask("- , #x"), (0, 0));
}
