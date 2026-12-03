//! Compatibility-safe checklist messages: the encrypted wire body is ordinary text.

use serde_json::{Value, json};

const MAX_ITEMS: usize = 12;
const MAX_ITEM_BYTES: usize = 160;

struct Item<'a> {
    text: &'a str,
    checked: bool,
    mark_offset: usize,
}

fn parse(body: &str) -> Option<Vec<Item<'_>>> {
    if body.len() > MAX_ITEMS * (MAX_ITEM_BYTES + 8) {
        return None;
    }
    let mut items = Vec::new();
    let mut offset = 0;
    for chunk in body.split_inclusive('\n') {
        if items.len() == MAX_ITEMS {
            return None;
        }
        let line = chunk.strip_suffix('\n').unwrap_or(chunk);
        let line = line.strip_suffix('\r').unwrap_or(line);
        let (checked, text) = if let Some(text) = line.strip_prefix("- [ ] ") {
            (false, text)
        } else if let Some(text) = line.strip_prefix("- [x] ").or_else(|| line.strip_prefix("- [X] ")) {
            (true, text)
        } else {
            return None;
        };
        let text = text.trim();
        if text.is_empty() || text.len() > MAX_ITEM_BYTES || text.contains("||") || text.chars().any(char::is_control) {
            return None;
        }
        items.push(Item { text, checked, mark_offset: offset + 3 });
        offset += chunk.len();
    }
    (!items.is_empty()).then_some(items)
}

pub(crate) fn widget(body: &str) -> Option<Value> {
    Some(json!({
        "kind": "checklist",
        "items": parse(body)?.iter().map(|item| json!({"text": item.text, "checked": item.checked})).collect::<Vec<_>>(),
    }))
}

pub(crate) fn set_item(body: &str, index: usize, checked: bool) -> Option<String> {
    let list = parse(body)?;
    let item = list.get(index)?;
    let mut result = body.to_owned();
    if item.checked != checked {
        result.replace_range(item.mark_offset..item.mark_offset + 1, if checked { "x" } else { " " });
    }
    Some(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checklist_roundtrip_preserves_readable_encrypted_text() {
        let old = "- [ ] Купить молоко\r\n- [X] Хлеб";
        let new = set_item(old, 0, true).unwrap();
        assert_eq!(new, "- [x] Купить молоко\r\n- [X] Хлеб");
        assert_eq!(set_item(&new, 1, true).as_deref(), Some(new.as_str()));
        assert_eq!(widget(&new).unwrap()["items"][0], json!({"text": "Купить молоко", "checked": true}));
        assert_eq!(set_item(&new, 1, false).as_deref(), Some("- [x] Купить молоко\r\n- [ ] Хлеб"));
    }

    #[test]
    fn only_a_complete_bounded_checklist_is_a_widget() {
        for s in ["", "- [ ] ", "prefix\n- [ ] A", "- [x] A\n\n- [ ] B",
                  "\u{0060}\u{0060}\u{0060}\n- [ ] A\n\u{0060}\u{0060}\u{0060}", "- [x] A\u{0007}B", "- [ ] ||hidden||"] {
            assert!(widget(s).is_none(), "{s:?}");
        }
        assert!(widget(&"- [ ] a\n".repeat(MAX_ITEMS)).is_some());
        assert!(widget(&"- [ ] a\n".repeat(MAX_ITEMS + 1)).is_none());
        assert!(widget(&format!("- [ ] {}", "a".repeat(MAX_ITEM_BYTES + 1))).is_none());
        assert!(set_item("- [ ] A", 1, true).is_none());
    }
}
