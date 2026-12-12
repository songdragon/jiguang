use super::*;
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

#[cfg(test)]
pub(super) fn cursor_byte(state: &TuiState) -> usize {
    cursor_in(&state.input, state.ui.cursor)
}

fn cursor_in(text: &str, position: usize) -> usize {
    let cursor = position.min(text.len());
    text.grapheme_indices(true)
        .map(|(i, _)| i)
        .chain(std::iter::once(text.len()))
        .take_while(|i| *i <= cursor)
        .last()
        .unwrap_or(0)
}

pub(super) fn insert_text(state: &mut TuiState, text: &str) {
    insert_at(&mut state.input, &mut state.ui.cursor, text);
}

pub(super) fn insert_at(input: &mut String, position: &mut usize, text: &str) {
    let cursor = cursor_in(input, *position);
    // Control sequences from pasted text must never become terminal commands.
    let clean: String = text
        .replace("\r\n", "\n")
        .replace('\r', "\n")
        .chars()
        .filter(|ch| !ch.is_control() || matches!(ch, '\n' | '\t'))
        .collect();
    input.insert_str(cursor, &clean);
    *position = cursor + clean.len();
}

pub(super) fn edit_key(state: &mut TuiState, key: KeyEvent) -> bool {
    edit_text(&mut state.input, &mut state.ui.cursor, key)
}

pub(super) fn edit_text(input: &mut String, position: &mut usize, key: KeyEvent) -> bool {
    let cursor = cursor_in(input, *position);
    let previous = input[..cursor]
        .grapheme_indices(true)
        .next_back()
        .map(|(i, _)| i)
        .unwrap_or(0);
    let next = input[cursor..]
        .graphemes(true)
        .next()
        .map(|s| cursor + s.len())
        .unwrap_or(cursor);
    match key.code {
        KeyCode::Left => *position = previous,
        KeyCode::Right => *position = next,
        KeyCode::Up | KeyCode::Down => {
            let start = input[..cursor].rfind('\n').map(|i| i + 1).unwrap_or(0);
            let column = input[start..cursor].graphemes(true).count();
            let target = if key.code == KeyCode::Up {
                if start == 0 {
                    0
                } else {
                    input[..start - 1].rfind('\n').map(|i| i + 1).unwrap_or(0)
                }
            } else {
                input[cursor..]
                    .find('\n')
                    .map(|i| cursor + i + 1)
                    .unwrap_or(start)
            };
            let end = input[target..]
                .find('\n')
                .map(|i| target + i)
                .unwrap_or(input.len());
            *position = input[target..end]
                .grapheme_indices(true)
                .nth(column)
                .map(|(i, _)| target + i)
                .unwrap_or(end);
        }
        KeyCode::Home => *position = input[..cursor].rfind('\n').map(|i| i + 1).unwrap_or(0),
        KeyCode::End => {
            *position = input[cursor..]
                .find('\n')
                .map(|i| cursor + i)
                .unwrap_or(input.len())
        }
        KeyCode::Backspace => {
            input.replace_range(previous..cursor, "");
            *position = previous;
        }
        KeyCode::Delete => {
            input.replace_range(cursor..next, "");
            *position = cursor;
        }
        KeyCode::Enter
            if key
                .modifiers
                .intersects(KeyModifiers::ALT | KeyModifiers::SHIFT) =>
        {
            insert_at(input, position, "\n")
        }
        KeyCode::Char(ch)
            if !key
                .modifiers
                .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
        {
            insert_at(input, position, &ch.to_string())
        }
        _ => return false,
    }
    true
}

// Render the same visual rows used for cursor placement, including CJK and emoji clusters.
pub(super) fn editor_rows(state: &TuiState, width: u16) -> (Vec<String>, usize, u16) {
    text_rows(&state.input, state.ui.cursor, width)
}

pub(super) fn text_rows(input: &str, position: usize, width: u16) -> (Vec<String>, usize, u16) {
    let width = usize::from(width.max(2));
    let cursor = cursor_in(input, position);
    let mut rows = vec![String::new()];
    let (mut row, mut col) = (0, 0);
    let (mut cursor_row, mut cursor_col) = (0, 0);
    for (offset, grapheme) in input.grapheme_indices(true) {
        if offset == cursor {
            cursor_row = row;
            cursor_col = col;
        }
        if grapheme == "\n" {
            rows.push(String::new());
            row += 1;
            col = 0;
            continue;
        }
        let display = if grapheme == "\t" { "    " } else { grapheme };
        let size = display.width();
        if col + size >= width && col > 0 {
            rows.push(String::new());
            row += 1;
            col = 0;
        }
        if offset == cursor {
            cursor_row = row;
            cursor_col = col;
        }
        rows[row].push_str(display);
        col += size;
    }
    if cursor == input.len() {
        cursor_row = row;
        cursor_col = col;
    }
    (rows, cursor_row, cursor_col.min(width - 1) as u16)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn independent_summary_editor_preserves_unicode_boundaries_and_sanitizes_paste() {
        let (mut text, mut cursor) = ("中👩‍💻".to_string(), usize::MAX);
        insert_at(&mut text, &mut cursor, "\r\nreview\u{1b}[31m");
        assert_eq!(text, "中👩‍💻\nreview[31m");
        cursor = "中👩‍💻".len();
        edit_text(
            &mut text,
            &mut cursor,
            KeyEvent::new(KeyCode::Backspace, KeyModifiers::NONE),
        );
        assert_eq!(text, "中\nreview[31m");
        cursor = 1;
        edit_text(
            &mut text,
            &mut cursor,
            KeyEvent::new(KeyCode::Delete, KeyModifiers::NONE),
        );
        assert_eq!(text, "\nreview[31m");
        assert!(!text_rows(&text, usize::MAX, 0).0.is_empty());
        assert!(!edit_text(
            &mut text,
            &mut cursor,
            KeyEvent::new(KeyCode::F(12), KeyModifiers::NONE)
        ));
    }
    #[test]
    fn edits_graphemes_in_middle_and_preserves_multiline_paste() {
        let mut state = TuiState::default();
        insert_text(&mut state, "中e\u{301}👩‍💻\nlast");
        state.ui.cursor = "中e\u{301}👩‍💻".len();
        edit_key(
            &mut state,
            KeyEvent::new(KeyCode::Backspace, KeyModifiers::NONE),
        );
        assert_eq!(state.input, "中e\u{301}\nlast");
        edit_key(&mut state, KeyEvent::new(KeyCode::Left, KeyModifiers::NONE));
        insert_text(&mut state, "X");
        assert_eq!(state.input, "中Xe\u{301}\nlast");
        insert_text(&mut state, "\r\n  code\u{1b}[31m");
        assert!(state.input.contains("\n  code[31m"));
    }
    #[test]
    fn handles_empty_invalid_cursor_and_wraps_wide_text() {
        let mut state = TuiState::default();
        edit_key(
            &mut state,
            KeyEvent::new(KeyCode::Delete, KeyModifiers::NONE),
        );
        insert_text(&mut state, "中文abcd");
        state.ui.cursor = 1;
        assert_eq!(cursor_byte(&state), 0);
        state.ui.cursor = usize::MAX;
        let (rows, row, col) = editor_rows(&state, 6);
        assert_eq!(rows, vec!["中文a", "bcd"]);
        assert_eq!((row, col), (1, 3));
    }
}
