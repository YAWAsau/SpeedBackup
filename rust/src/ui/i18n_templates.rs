// Exact matches, templates and aliases come from the same generated catalog.
// Slot order is validated at generation time, so captures can be replayed
// verbatim without interpreting paths or app names as format strings.
type Table = &'static [(&'static str, &'static str)];
type Pattern = (char, &'static [&'static str], &'static [&'static str]);

fn lookup(table: Table, key: &str) -> Option<&'static str> {
    table
        .binary_search_by_key(&key, |(k, _)| *k)
        .ok()
        .map(|idx| table[idx].1)
}

pub(crate) fn translate_zh_cn(text: &str) -> String {
    if let Some(exact) = lookup(ZH_CN, text) {
        return exact.to_owned();
    }
    if text.is_ascii() {
        return text.to_owned();
    }
    render_template_with(text, ZH_CN_PATTERNS).unwrap_or_else(|| super::opencc::t2s(text))
}

fn render_template_with(line: &str, patterns: &[Pattern]) -> Option<String> {
    if line.len() > 8192 {
        return None;
    }
    let first = line.chars().next()?;
    for key in [first, '\0'] {
        let start = patterns.partition_point(|(c, _, _)| *c < key);
        for &(initial, parts, output) in &patterns[start..] {
            if initial != key {
                break;
            }
            if !line.starts_with(parts[0]) || !line.ends_with(parts[parts.len() - 1]) {
                continue;
            }
            let mut values = [""; 16];
            let mut tail = &line[parts[0].len()..];
            let mut count = 0;
            for &sep in &parts[1..] {
                let Some((value, rest)) = (if count + 2 == parts.len() {
                    tail.strip_suffix(sep).map(|s| (s, ""))
                } else {
                    tail.split_once(sep)
                }) else {
                    break;
                };
                values[count] = value;
                count += 1;
                tail = rest;
            }
            if count + 1 != parts.len() {
                continue;
            }
            let mut result = String::with_capacity(line.len());
            result.push_str(output[0]);
            for (value, literal) in values[..count].iter().zip(&output[1..]) {
                result.push_str(value);
                result.push_str(literal);
            }
            return Some(result);
        }
    }
    None
}

fn translate_with(text: &str, table: Table, patterns: &[Pattern]) -> String {
    if let Some(exact) = lookup(table, text) {
        return exact.to_owned();
    }
    if text.is_ascii() {
        return text.to_owned();
    }
    if let Some(rendered) = render_template_with(text, patterns) {
        return rendered;
    }
    if text.contains('\n') {
        return text
            .split('\n')
            .map(|line| translate_with(line, table, patterns))
            .collect::<Vec<_>>()
            .join("\n");
    }
    // Match a translated label at the start, leaving opaque values intact.
    for sep in ["：", ": "] {
        if let Some((head, tail)) = text.split_once(sep) {
            if let Some(label) =
                lookup(table, head).or_else(|| lookup(table, &text[..head.len() + sep.len()]))
            {
                let value = lookup(table, tail).unwrap_or(tail);
                let prefix = label.trim_end();
                return if prefix.ends_with([':', '：']) {
                    format!("{prefix} {value}")
                } else {
                    format!("{prefix}: {value}")
                };
            }
        }
    }
    text.to_owned()
}
