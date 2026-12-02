// @ mentions in the chat box: type @ and a few letters to pick a part or group, like
// files in Claude Code. What is mentioned goes to the model with its size and place,
// so it needn't look the part up first.

/// A part or group that can be mentioned.
#[derive(Debug, Clone, PartialEq)]
pub struct Mentionable {
    pub name: String,
    /// Shown beside the name in the list: the part's group, or "group".
    pub hint: String,
    /// What the model is told about it when it is mentioned.
    pub about: String,
}

/// Most suggestions shown at once.
pub const SHOWN: usize = 8;

/// The `@word` being typed at `cursor` (a char index): where the `@` is (char index)
/// and the letters after it. None unless the `@` starts a word.
pub fn typing(text: &str, cursor: usize) -> Option<(usize, String)> {
    let chars: Vec<char> = text.chars().collect();
    let cursor = cursor.min(chars.len());
    let mut start = cursor;
    while start > 0 && !chars[start - 1].is_whitespace() && chars[start - 1] != '@' {
        start -= 1;
    }
    let at = start.checked_sub(1)?;
    let starts_word = at == 0 || chars[at - 1].is_whitespace();
    (chars[at] == '@' && starts_word).then(|| (at, chars[start..cursor].iter().collect()))
}

/// Suggestions for what has been typed: names that start with it first, then names
/// that contain it, then ones whose group does. Case is ignored.
pub fn suggest<'a>(items: &'a [Mentionable], typed: &str) -> Vec<&'a Mentionable> {
    let typed = typed.to_lowercase();
    let rank = |item: &Mentionable| {
        let name = item.name.to_lowercase();
        if name.starts_with(&typed) {
            Some(0)
        } else if name.contains(&typed) {
            Some(1)
        } else if item.hint.to_lowercase().contains(&typed) {
            Some(2)
        } else {
            None
        }
    };
    let mut found: Vec<(usize, &Mentionable)> = items.iter().filter_map(|i| Some((rank(i)?, i))).collect();
    // Stable, so parts keep the order of the parts list within each rank.
    found.sort_by_key(|(r, _)| *r);
    found.into_iter().take(SHOWN).map(|(_, i)| i).collect()
}

/// How a name is written in the message. Names with spaces are quoted.
pub fn token(name: &str) -> String {
    if name.chars().any(char::is_whitespace) {
        format!("@\"{name}\"")
    } else {
        format!("@{name}")
    }
}

/// Replace the `@word` from char `at` to `cursor` with the picked name. Returns the
/// new text and where the cursor goes (a char index).
pub fn insert(text: &str, at: usize, cursor: usize, name: &str) -> (String, usize) {
    let chars: Vec<char> = text.chars().collect();
    let before: String = chars[..at].iter().collect();
    let after: String = chars[cursor.min(chars.len())..].iter().collect();
    let space = if after.starts_with(char::is_whitespace) { "" } else { " " };
    let put = format!("{}{space}", token(name));
    let cursor = at + put.chars().count();
    (format!("{before}{put}{after}"), cursor)
}

/// The note sent with a message about everything it mentions, or None.
pub fn note(text: &str, items: &[Mentionable]) -> Option<String> {
    let mut said: Vec<&Mentionable> = items.iter().filter(|i| mentions(text, &i.name)).collect();
    // A longer name that contains a shorter one ("Lid" and "Lid_2") shouldn't count both.
    said.dedup_by(|a, b| a.name == b.name);
    if said.is_empty() {
        return None;
    }
    let lines: Vec<&str> = said.iter().map(|i| i.about.as_str()).collect();
    Some(format!("Mentioned: {}", lines.join("; ")))
}

/// A face, edge or corner the user Alt-clicked, from the worker's description of it.
/// Named like `Bracket.face12`, numbered as inspect_part and measure number them.
pub fn reference(part: &str, facts: &serde_json::Value) -> Option<Mentionable> {
    let index = facts["index"].as_u64()?;
    let kind = match facts["kind"].as_str()? {
        "vertex" => "corner",
        other => other,
    };
    let mut details = facts.clone();
    if let Some(map) = details.as_object_mut() {
        map.remove("kind");
        map.remove("index");
    }
    let name = format!("{part}.{kind}{index}");
    let about = format!(
        "{kind} {index} of part '{part}' (numbered as inspect_part and measure number them), in assembly mm: {details}"
    );
    Some(Mentionable { name, hint: format!("{kind} you pointed at"), about })
}

fn mentions(text: &str, name: &str) -> bool {
    let token = token(name);
    text.match_indices(&token).any(|(i, _)| {
        // The whole name, not the start of a longer one.
        let next = text[i + token.len()..].chars().next();
        next.is_none_or(|c| !(c.is_alphanumeric() || c == '_' || c == '-'))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(name: &str, hint: &str) -> Mentionable {
        Mentionable { name: name.into(), hint: hint.into(), about: format!("{name} ({hint})") }
    }

    #[test]
    fn an_at_starting_a_word_opens_the_list() {
        assert_eq!(typing("move @ba", 8), Some((5, "ba".into())));
        assert_eq!(typing("@", 1), Some((0, String::new())));
        assert_eq!(typing("mail me@home", 12), None, "not after a letter");
        assert_eq!(typing("move @base now", 14), None, "the cursor has left the word");
        assert_eq!(typing("move @base now", 10), Some((5, "base".into())));
        assert_eq!(typing("héllo @é", 8), Some((6, "é".into())), "counts chars, not bytes");
    }

    #[test]
    fn suggestions_rank_starts_then_contains_then_group() {
        let items = [item("Lid", "Box"), item("Base", "Box"), item("Baseplate", "Frame"), item("Rod", "Base parts")];
        let names: Vec<&str> = suggest(&items, "ba").iter().map(|i| i.name.as_str()).collect();
        assert_eq!(names, ["Base", "Baseplate", "Rod"]);
        let names: Vec<&str> = suggest(&items, "SE").iter().map(|i| i.name.as_str()).collect();
        assert_eq!(names, ["Base", "Baseplate", "Rod"]);
        assert_eq!(suggest(&items, "").len(), 4);
        let many: Vec<Mentionable> = (0..20).map(|i| item(&format!("P{i}"), "")).collect();
        assert_eq!(suggest(&many, "p").len(), SHOWN);
    }

    #[test]
    fn picking_replaces_the_typed_word() {
        assert_eq!(insert("move @ba up", 5, 8, "Base"), ("move @Base up".into(), 10));
        assert_eq!(insert("@", 0, 1, "Top lid"), ("@\"Top lid\" ".into(), 11));
    }

    #[test]
    fn a_clicked_face_becomes_a_named_reference() {
        let facts = serde_json::json!({ "kind": "face", "index": 12, "type": "plane", "normal": [0, 0, 1], "centre": [1, 2, 3] });
        let made = reference("Bracket", &facts).unwrap();
        assert_eq!(made.name, "Bracket.face12");
        assert!(made.about.starts_with("face 12 of part 'Bracket'"), "{}", made.about);
        assert!(made.about.contains("\"normal\":[0,0,1]") && !made.about.contains("\"index\""), "{}", made.about);
        let corner = reference("Bracket", &serde_json::json!({ "kind": "vertex", "index": 3, "position": [0, 0, 0] })).unwrap();
        assert_eq!(corner.name, "Bracket.corner3");
        // Mentioning the reference doesn't also count as a separate part called "Bracket.face1".
        let items = [made.clone()];
        assert!(note("fillet @Bracket.face12 please", &items).unwrap().contains("face 12"));
        assert_eq!(note("fillet @Bracket.face1 please", &items), None);
    }

    #[test]
    fn only_whole_mentions_are_sent() {
        let items = [item("Lid", "Box"), item("Lid_2", "Box"), item("Top lid", "group")];
        assert_eq!(note("raise @Lid_2 by 5", &items).unwrap(), "Mentioned: Lid_2 (Box)");
        assert_eq!(note("raise @Lid and @\"Top lid\"", &items).unwrap(), "Mentioned: Lid (Box); Top lid (group)");
        assert_eq!(note("no mentions here, Lid", &items), None);
    }
}
