#![allow(dead_code)]

use core::ffi::c_char;

/// Format a C printf format string with up to 7 AAPCS64 register arguments (`x1..x7`)
/// into `out` (always NUL-terminated when `!out.is_empty()`), returning bytes written
/// excluding the NUL terminator. Pure-Rust `no_std` (zero `c_variadic`, zero `vsnprintf`).
/// # Safety
/// `buf`, `fmt`, and `args` must be valid for the duration of formatting, matching C `vsnprintf` contracts.
pub unsafe fn format_printf_args(out: &mut [u8], fmt: *const c_char, args: &[u64; 7]) -> usize {
    if out.is_empty() {
        return 0;
    }
    if fmt.is_null() {
        out[0] = 0;
        return 0;
    }

    let mut pos = 0usize;
    let max_pos = out.len() - 1;
    let mut arg_idx = 0usize;
    let mut p = fmt.cast::<u8>();

    let mut next_arg = || -> u64 {
        if arg_idx < args.len() {
            let v = args[arg_idx];
            arg_idx += 1;
            v
        } else {
            0
        }
    };

    let push_byte = |pos: &mut usize, out: &mut [u8], b: u8| {
        if *pos < max_pos {
            out[*pos] = b;
            *pos += 1;
        }
    };

    while *p != 0 && pos < max_pos {
        let b = *p;
        if b != b'%' {
            push_byte(&mut pos, out, b);
            p = p.add(1);
            continue;
        }
        p = p.add(1);
        if *p == 0 {
            break;
        }
        if *p == b'%' {
            push_byte(&mut pos, out, b'%');
            p = p.add(1);
            continue;
        }

        // Flags
        let mut left_align = false;
        let mut zero_pad = false;
        let mut plus_sign = false;
        let mut space_sign = false;
        let mut alt_form = false;
        loop {
            match *p {
                b'-' => left_align = true,
                b'0' => zero_pad = true,
                b'+' => plus_sign = true,
                b'#' => alt_form = true,
                b' ' => space_sign = true,
                _ => break,
            }
            p = p.add(1);
        }
        if left_align {
            zero_pad = false;
        }

        // Width
        let mut width: usize = 0;
        if *p == b'*' {
            let w = (next_arg() as i32) as i64;
            if w < 0 {
                left_align = true;
                zero_pad = false;
                width = (-w) as usize;
            } else {
                width = w as usize;
            }
            p = p.add(1);
        } else {
            while (*p).is_ascii_digit() {
                width = width
                    .saturating_mul(10)
                    .saturating_add((*p - b'0') as usize);
                p = p.add(1);
            }
        }

        // Precision
        let mut has_prec = false;
        let mut prec: usize = 0;
        if *p == b'.' {
            has_prec = true;
            p = p.add(1);
            if *p == b'*' {
                let pr = (next_arg() as i32) as i64;
                if pr < 0 {
                    has_prec = false;
                    prec = 0;
                } else {
                    prec = pr as usize;
                }
                p = p.add(1);
            } else {
                while (*p).is_ascii_digit() {
                    prec = prec.saturating_mul(10).saturating_add((*p - b'0') as usize);
                    p = p.add(1);
                }
            }
        }

        // Length modifier
        let mut is_64 = false;
        let mut is_short = 0u8;
        match *p {
            b'l' => {
                is_64 = true;
                p = p.add(1);
                if *p == b'l' {
                    p = p.add(1);
                }
            }
            b'z' | b't' | b'j' => {
                is_64 = true;
                p = p.add(1);
            }
            b'h' => {
                is_short = 1;
                p = p.add(1);
                if *p == b'h' {
                    is_short = 2;
                    p = p.add(1);
                }
            }
            _ => {}
        }

        let spec = *p;
        if spec == 0 {
            break;
        }
        p = p.add(1);

        match spec {
            b's' => {
                let ptr = next_arg() as usize as *const u8;
                if ptr.is_null() {
                    let s = b"(null)";
                    let slice = if has_prec {
                        &s[..prec.min(s.len())]
                    } else {
                        &s[..]
                    };
                    push_padded(&mut pos, out, max_pos, b"", slice, width, false, left_align);
                } else {
                    let mut len = 0usize;
                    let limit = if has_prec { prec.min(1024) } else { 1024 };
                    while len < limit && *ptr.add(len) != 0 {
                        len += 1;
                    }
                    let slice = core::slice::from_raw_parts(ptr, len);
                    push_padded(&mut pos, out, max_pos, b"", slice, width, false, left_align);
                }
            }
            b'c' => {
                let ch = (next_arg() & 0xFF) as u8;
                let buf = [ch];
                push_padded(&mut pos, out, max_pos, b"", &buf, width, false, left_align);
            }
            b'd' | b'i' => {
                let raw = next_arg();
                let val: i64 = if is_64 {
                    raw as i64
                } else if is_short == 2 {
                    (raw as i8) as i64
                } else if is_short == 1 {
                    (raw as i16) as i64
                } else {
                    (raw as i32) as i64
                };
                let neg = val < 0;
                let mag: u64 = if neg {
                    (-(val as i128)) as u64
                } else {
                    val as u64
                };
                let prefix: &[u8] = if neg {
                    b"-"
                } else if plus_sign {
                    b"+"
                } else if space_sign {
                    b" "
                } else {
                    b""
                };
                let mut tmp = [0u8; 32];
                let digits = fmt_uint(&mut tmp, mag, 10, false, if has_prec { prec } else { 1 });
                let zp = zero_pad && !has_prec;
                push_padded(
                    &mut pos, out, max_pos, prefix, digits, width, zp, left_align,
                );
            }
            b'u' | b'x' | b'X' | b'o' => {
                let raw = next_arg();
                let val: u64 = if is_64 {
                    raw
                } else if is_short == 2 {
                    raw as u8 as u64
                } else if is_short == 1 {
                    raw as u16 as u64
                } else {
                    raw as u32 as u64
                };
                let base = match spec {
                    b'o' => 8,
                    b'x' | b'X' => 16,
                    _ => 10,
                };
                let upper = spec == b'X';
                let prefix: &[u8] = if alt_form && val != 0 {
                    match spec {
                        b'x' => b"0x",
                        b'X' => b"0X",
                        b'o' => b"0",
                        _ => b"",
                    }
                } else {
                    b""
                };
                let mut tmp = [0u8; 32];
                let digits = fmt_uint(&mut tmp, val, base, upper, if has_prec { prec } else { 1 });
                let zp = zero_pad && !has_prec;
                push_padded(
                    &mut pos, out, max_pos, prefix, digits, width, zp, left_align,
                );
            }
            b'p' => {
                let val = next_arg();
                let mut tmp = [0u8; 32];
                let digits = fmt_uint(&mut tmp, val, 16, false, 1);
                push_padded(
                    &mut pos, out, max_pos, b"0x", digits, width, zero_pad, left_align,
                );
            }
            _ => {
                // Unknown specifier: emit literally
                push_byte(&mut pos, out, b'%');
                push_byte(&mut pos, out, spec);
            }
        }
    }

    out[pos] = 0;
    pos
}

fn fmt_uint(buf: &mut [u8; 32], mut val: u64, base: u64, upper: bool, min_digits: usize) -> &[u8] {
    if val == 0 && min_digits == 0 {
        return &[];
    }
    let alpha = if upper {
        b"0123456789ABCDEF"
    } else {
        b"0123456789abcdef"
    };
    let mut i = buf.len();
    if val == 0 {
        i -= 1;
        buf[i] = b'0';
    } else {
        while val > 0 && i > 0 {
            i -= 1;
            buf[i] = alpha[(val % base) as usize];
            val /= base;
        }
    }
    while buf.len() - i < min_digits && i > 0 {
        i -= 1;
        buf[i] = b'0';
    }
    &buf[i..]
}

#[allow(clippy::too_many_arguments)]
fn push_padded(
    pos: &mut usize,
    out: &mut [u8],
    max_pos: usize,
    prefix: &[u8],
    body: &[u8],
    width: usize,
    zero_pad: bool,
    left_align: bool,
) {
    let total = prefix.len() + body.len();
    let pad = width.saturating_sub(total);
    let mut put = |b: u8| {
        if *pos < max_pos {
            out[*pos] = b;
            *pos += 1;
        }
    };

    if !left_align && !zero_pad {
        for _ in 0..pad {
            put(b' ');
        }
    }
    for &b in prefix {
        put(b);
    }
    if !left_align && zero_pad {
        for _ in 0..pad {
            put(b'0');
        }
    }
    for &b in body {
        put(b);
    }
    if left_align {
        for _ in 0..pad {
            put(b' ');
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(fmt: &[u8], args: [u64; 7]) -> alloc::string::String {
        let mut buf = [0u8; 256];
        let n = unsafe { format_printf_args(&mut buf, fmt.as_ptr() as *const c_char, &args) };
        alloc::string::String::from_utf8_lossy(&buf[..n]).into_owned()
    }

    #[test]
    fn printf_basic_and_hex_and_width() {
        assert_eq!(
            run(
                b"[svc] id=%u tid=0x%016llx sign=%d %s%%\0",
                [
                    42,
                    0x0100_0000_0001_2345,
                    (-7i32) as u32 as u64,
                    c"ok".as_ptr() as u64,
                    0,
                    0,
                    0
                ]
            ),
            "[svc] id=42 tid=0x0100000000012345 sign=-7 ok%"
        );
    }

    #[test]
    fn printf_precision_star_and_null() {
        assert_eq!(
            run(
                b"%.*s|%s|%p\0",
                [3, c"abcdef".as_ptr() as u64, 0, 0x1234, 0, 0, 0]
            ),
            "abc|(null)|0x1234"
        );
    }

    #[test]
    fn printf_left_align_and_truncation() {
        assert_eq!(
            run(b"[%-5s] %04u\0", [c"hi".as_ptr() as u64, 9, 0, 0, 0, 0, 0]),
            "[hi   ] 0009"
        );
        let mut small = [0xAAu8; 6];
        let n = unsafe { format_printf_args(&mut small, c"abcdefgh".as_ptr(), &[0; 7]) };
        assert_eq!(n, 5);
        assert_eq!(&small, b"abcde\0");
    }

    #[test]
    fn printf_negative_star_width_precision_and_space_flag() {
        // Negative width passed as 32-bit C `int` (zero-extended in 64-bit register/slot)
        assert_eq!(
            run(b"[%*d]\0", [(-5i32) as u32 as u64, 42, 0, 0, 0, 0, 0]),
            "[42   ]"
        );
        // Negative precision passed as 32-bit C `int` must ignore precision (print full string)
        assert_eq!(
            run(
                b"[%.*s]\0",
                [
                    (-1i32) as u32 as u64,
                    c"abcdef".as_ptr() as u64,
                    0,
                    0,
                    0,
                    0,
                    0
                ]
            ),
            "[abcdef]"
        );
        // Space flag on positive vs negative signed decimal (`+` overrides ` `)
        assert_eq!(
            run(
                b"[% d|% d|% +d]\0",
                [7, (-7i32) as u32 as u64, 7, 0, 0, 0, 0]
            ),
            "[ 7|-7|+7]"
        );
    }
}
