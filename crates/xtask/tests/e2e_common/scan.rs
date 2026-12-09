//! Source scanning for the E2E checks: comments, literals and `#[cfg(test)]` stripped, calls and function bodies found.

use super::*;

fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn match_raw_string_prefix(b: &[u8], i: usize) -> Option<(usize, usize)> {
    if i > 0 && is_ident_byte(b[i - 1]) {
        return None;
    }
    let prefix_len = if b[i..].starts_with(b"br") || b[i..].starts_with(b"cr") {
        2
    } else if b[i] == b'r' {
        1
    } else {
        return None;
    };
    let mut j = i + prefix_len;
    let mut hashes = 0usize;
    while j < b.len() && b[j] == b'#' {
        hashes += 1;
        j += 1;
    }
    if b.get(j) == Some(&b'"') {
        Some((j + 1, hashes))
    } else {
        None
    }
}

fn strip_comments_and_literals(src: &str) -> String {
    let b = src.as_bytes();
    let mut out = String::with_capacity(src.len());
    let mut i = 0usize;
    while i < b.len() {
        if b[i..].starts_with(b"//") {
            while i < b.len() && b[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if b[i..].starts_with(b"/*") {
            let mut depth = 1usize;
            i += 2;
            while i < b.len() && depth > 0 {
                if b[i..].starts_with(b"/*") {
                    depth += 1;
                    i += 2;
                } else if b[i..].starts_with(b"*/") {
                    depth -= 1;
                    i += 2;
                } else {
                    if b[i] == b'\n' {
                        out.push('\n');
                    }
                    i += 1;
                }
            }
            out.push(' ');
            continue;
        }
        if let Some((mut j, hashes)) = match_raw_string_prefix(b, i) {
            out.push(' ');
            while j < b.len() {
                if b[j] == b'\n' {
                    out.push('\n');
                }
                if b[j] == b'"' && b.get(j + 1..j + 1 + hashes).is_some_and(|s| s.iter().all(|&c| c == b'#')) {
                    j += 1 + hashes;
                    break;
                }
                j += 1;
            }
            i = j;
            continue;
        }
        if b[i] == b'"' {
            out.push(' ');
            i += 1;
            let mut esc = false;
            while i < b.len() {
                let ch = b[i];
                if ch == b'\n' {
                    out.push('\n');
                }
                i += 1;
                if esc {
                    esc = false;
                } else if ch == b'\\' {
                    esc = true;
                } else if ch == b'"' {
                    break;
                }
            }
            continue;
        }
        if b[i] == b'\'' {
            if b.get(i + 1) == Some(&b'\\') {
                let mut j = i + 2;
                if j < b.len() && b[j] != b'\n' {
                    j += 1;
                }
                let limit = (i + 16).min(b.len());
                while j < limit && b[j] != b'\n' && b[j] != b'\'' {
                    j += 1;
                }
                if j < limit && b[j] == b'\'' {
                    out.push(' ');
                    i = j + 1;
                    continue;
                }
            } else if let Some(ch) = src[i + 1..].chars().next() {
                let after = i + 1 + ch.len_utf8();
                if ch != '\n' && ch != '\'' && ch != '\\' && b.get(after) == Some(&b'\'') {
                    out.push(' ');
                    i = after + 1;
                    continue;
                }
            }
        }
        let ch = src[i..].chars().next().expect("valid utf8");
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

pub fn strip_rust_comments_and_cfg_test(src: &str) -> String {
    let lexed = strip_comments_and_literals(src);
    let (mut out, mut cfg_test, mut depth, mut bracket) = (String::with_capacity(lexed.len()), false, 0usize, 0usize);
    for raw in lexed.lines() {
        if depth == 0 && raw.trim().starts_with("#[cfg(test)]") {
            cfg_test = true;
            bracket = 0;
        }
        for ch in raw.chars() {
            if depth > 0 {
                if ch == '{' {
                    depth += 1;
                } else if ch == '}' {
                    depth -= 1;
                }
            } else if cfg_test {
                match ch {
                    '[' => bracket += 1,
                    ']' => bracket = bracket.saturating_sub(1),
                    '{' if bracket == 0 => {
                        depth = 1;
                        cfg_test = false;
                    }
                    ';' if bracket == 0 => {
                        cfg_test = false;
                    }
                    _ => {}
                }
            } else {
                out.push(ch);
            }
        }
        out.push('\n');
    }
    out
}

fn has_call_paren_after(b: &[u8], mut j: usize) -> bool {
    while j < b.len() && b[j].is_ascii_whitespace() {
        j += 1;
    }
    if b.get(j..j + 2) == Some(b"::") {
        j += 2;
        while j < b.len() && b[j].is_ascii_whitespace() {
            j += 1;
        }
        if b.get(j) != Some(&b'<') {
            return false;
        }
        let mut depth = 0usize;
        while j < b.len() {
            if b[j] == b'<' {
                depth += 1;
            } else if b[j] == b'>' && !(j > 0 && b[j - 1] == b'-') {
                depth -= 1;
                if depth == 0 {
                    j += 1;
                    break;
                }
            }
            j += 1;
        }
        if depth != 0 {
            return false;
        }
        while j < b.len() && b[j].is_ascii_whitespace() {
            j += 1;
        }
    }
    b.get(j) == Some(&b'(')
}

pub fn contains_call_at_ident_boundary(haystack: &str, call: &str) -> bool {
    let ident = call.strip_suffix('(').unwrap_or(call);
    if ident.is_empty() {
        return false;
    }
    let b = haystack.as_bytes();
    let mut start = 0usize;
    while let Some(pos) = haystack[start..].find(ident) {
        let abs = start + pos;
        let after = abs + ident.len();
        let left_ok = abs == 0 || !is_ident_byte(b[abs - 1]);
        let right_ok = after >= b.len() || !is_ident_byte(b[after]);
        if left_ok && right_ok {
            let mut prev = abs;
            while prev > 0 && b[prev - 1].is_ascii_whitespace() {
                prev -= 1;
            }
            let is_method_call = prev > 0 && b[prev - 1] == b'.' && !(prev >= 2 && b[prev - 2] == b'.');
            if !is_method_call && has_call_paren_after(b, after) {
                return true;
            }
        }
        start = after;
    }
    false
}

fn find_matching_brace(b: &[u8], open_brace: usize) -> usize {
    let mut depth = 0usize;
    let mut end = open_brace;
    while end < b.len() {
        if b[end] == b'{' {
            depth += 1;
        } else if b[end] == b'}' {
            depth -= 1;
            if depth == 0 {
                return end + 1;
            }
        }
        end += 1;
    }
    b.len()
}

fn parse_fn_at(clean_src: &str, i: usize) -> Option<(&str, usize, usize)> {
    let b = clean_src.as_bytes();
    if !b[i..].starts_with(b"fn")
        || (i > 0 && is_ident_byte(b[i - 1]))
        || !b.get(i + 2).is_some_and(|c| c.is_ascii_whitespace())
    {
        return None;
    }
    let mut j = i + 2;
    while j < b.len() && b[j].is_ascii_whitespace() {
        j += 1;
    }
    let name_start = j;
    while j < b.len() && is_ident_byte(b[j]) {
        j += 1;
    }
    if j == name_start {
        return None;
    }
    let fn_name = &clean_src[name_start..j];
    let (mut paren, mut bracket) = (0usize, 0usize);
    let mut k = j;
    while k < b.len() {
        match b[k] {
            b'(' => paren += 1,
            b')' => paren = paren.saturating_sub(1),
            b'[' => bracket += 1,
            b']' => bracket = bracket.saturating_sub(1),
            b';' if paren == 0 && bracket == 0 => return None,
            b'{' if paren == 0 && bracket == 0 => {
                let end = find_matching_brace(b, k);
                return Some((fn_name, k, end));
            }
            _ => {}
        }
        k += 1;
    }
    None
}

fn own_fn_body(clean_src: &str, bs: usize, end: usize) -> String {
    let mut own = String::with_capacity(end.saturating_sub(bs));
    let inner_end = end.saturating_sub(1).max(bs);
    let mut pos = bs;
    if pos < end {
        own.push('{');
        pos += 1;
    }
    while pos < inner_end {
        if let Some((_, nested_bs, nested_end)) = parse_fn_at(clean_src, pos) {
            if nested_bs < inner_end {
                own.push(' ');
                pos = nested_end.min(inner_end);
                continue;
            }
        }
        let ch = clean_src[pos..].chars().next().expect("valid utf8");
        own.push(ch);
        pos += ch.len_utf8();
    }
    if end > bs && clean_src.as_bytes().get(end - 1) == Some(&b'}') {
        own.push('}');
    }
    own
}

pub fn find_unguarded_newlib_fns(clean_src: &str) -> Vec<(String, &'static str)> {
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < clean_src.len() {
        if let Some((fn_name, bs, end)) = parse_fn_at(clean_src, i) {
            let body = own_fn_body(clean_src, bs, end);
            let guarded = body.contains("kanso_shims_tls_enter")
                || body.contains("KansoTlsGuard")
                || body.contains("with_host_tls");
            if !guarded {
                for &bad in FORBIDDEN_NEWLIB_CALLS {
                    if contains_call_at_ident_boundary(&body, bad) {
                        out.push((fn_name.to_string(), bad));
                    }
                }
            }
            i = bs + 1;
            continue;
        }
        let ch = clean_src[i..].chars().next().expect("valid utf8");
        i += ch.len_utf8();
    }
    out
}

pub fn collect_non_test_rust(src_dir: &Path) -> String {
    let mut buf = String::new();
    for p in walk_files(src_dir, &["tests"]) {
        if p.file_name().and_then(|s| s.to_str()) == Some("tests.rs") {
            continue;
        }
        if p.extension().and_then(|e| e.to_str()) == Some("rs") {
            buf.push_str(&strip_rust_comments_and_cfg_test(&read_str(&p)));
            buf.push('\n');
        }
    }
    buf
}

pub fn collect_all_rust(src_dir: &Path) -> String {
    walk_files(src_dir, &[])
        .into_iter()
        .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("rs"))
        .map(|p| read_str(&p))
        .collect::<Vec<_>>()
        .join("\n")
}
