// SPDX-License-Identifier: GPL-2.0-or-later
//! A line of text the person edits: the text, the cursor in it, and the pending text of the
//! on-screen keyboard's writing paper. All positions are bytes, always between two characters.

/// The most text the input method is told about: a Wayland message holds 4096 bytes, and the
/// protocol asks for at most 4000.
const SURROUND_MAX: usize = 3000;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Edit {
    text: String,
    cursor: usize,
    /// shown at the cursor, not part of the text yet (`preedit_string`)
    pending: String,
}

fn floor(s: &str, mut i: usize) -> usize {
    i = i.min(s.len());
    while !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

fn ceil(s: &str, mut i: usize) -> usize {
    i = i.min(s.len());
    while !s.is_char_boundary(i) {
        i += 1;
    }
    i
}

impl Edit {
    /// `text` with the cursor at its end.
    pub fn new(text: &str) -> Edit {
        Edit { text: text.to_string(), cursor: text.len(), pending: String::new() }
    }

    pub fn text(&self) -> &str {
        &self.text
    }
    pub fn cursor(&self) -> usize {
        self.cursor
    }
    pub fn before(&self) -> &str {
        &self.text[..self.cursor]
    }
    pub fn after(&self) -> &str {
        &self.text[self.cursor..]
    }
    pub fn is_blank(&self) -> bool {
        self.text.trim().is_empty()
    }

    pub fn set(&mut self, text: &str) {
        *self = Edit::new(text);
    }
    pub fn clear(&mut self) {
        *self = Edit::default();
    }

    pub fn insert(&mut self, s: &str) {
        self.text.insert_str(self.cursor, s);
        self.cursor += s.len();
    }

    /// Inserts words (from the pen): set apart from the text around them by a space.
    pub fn insert_words(&mut self, s: &str) {
        if !self.before().is_empty() && !self.before().ends_with(char::is_whitespace) {
            self.insert(" ");
        }
        self.insert(s);
        if self.after().starts_with(char::is_alphanumeric) {
            self.insert(" ");
        }
    }

    fn prev(&self) -> usize {
        self.before().char_indices().next_back().map_or(0, |(i, _)| i)
    }
    fn next(&self) -> usize {
        self.cursor + self.after().chars().next().map_or(0, char::len_utf8)
    }

    pub fn backspace(&mut self) {
        let p = self.prev();
        self.text.replace_range(p..self.cursor, "");
        self.cursor = p;
    }
    /// Removes the character after the cursor (Delete).
    pub fn delete(&mut self) {
        let n = self.next();
        self.text.replace_range(self.cursor..n, "");
    }
    pub fn left(&mut self) {
        self.cursor = self.prev();
    }
    pub fn right(&mut self) {
        self.cursor = self.next();
    }
    pub fn move_to(&mut self, i: usize) {
        self.cursor = floor(&self.text, i);
    }

    /// Removes `before` and `after` bytes around the cursor (`delete_surrounding_text`); a
    /// character that is hit in part goes as a whole.
    pub fn delete_around(&mut self, before: usize, after: usize) {
        let a = floor(&self.text, self.cursor.saturating_sub(before));
        let b = ceil(&self.text, self.cursor.saturating_add(after));
        self.text.replace_range(a..b, "");
        self.cursor = a;
    }

    pub fn set_pending(&mut self, s: &str) {
        self.pending = s.to_string();
    }
    pub fn has_pending(&self) -> bool {
        !self.pending.is_empty()
    }

    /// What is shown: the text with the pending text at the cursor, where the caret stands in
    /// it, and which part of it is pending.
    pub fn shown(&self) -> (String, usize, (usize, usize)) {
        let end = self.cursor + self.pending.len();
        (format!("{}{}{}", self.before(), self.pending, self.after()), end, (self.cursor, end))
    }

    /// The text around the cursor for the input method, and the cursor in it.
    pub fn surrounding(&self) -> (String, i32) {
        let a = ceil(&self.text, self.cursor.saturating_sub(SURROUND_MAX * 2 / 3));
        let b = floor(&self.text, a + SURROUND_MAX);
        (self.text[a..b].to_string(), (self.cursor - a) as i32)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typing_and_deleting_happen_at_the_cursor() {
        let mut e = Edit::new("Grße");
        e.left();
        e.left();
        e.insert("ü");
        assert_eq!((e.text(), e.before()), ("Grüße", "Grü"));
        e.backspace();
        assert_eq!((e.text(), e.before()), ("Grße", "Gr"));
        e.delete();
        assert_eq!((e.text(), e.before()), ("Gre", "Gr"));
        e.move_to(0);
        e.backspace();
        e.left();
        assert_eq!((e.text(), e.cursor()), ("Gre", 0));
        e.move_to(99);
        e.delete();
        e.right();
        assert_eq!((e.text(), e.cursor()), ("Gre", 3));
    }

    #[test]
    fn the_input_method_deletes_around_the_cursor() {
        let mut e = Edit::new("one two three");
        e.move_to(7);
        e.delete_around(3, 6);
        assert_eq!((e.text(), e.cursor()), ("one ", 4));
        // half of a character takes the whole one, more than there is takes what there is
        let mut e = Edit::new("aß");
        e.delete_around(1, 5);
        assert_eq!(e.text(), "a");
        e.delete_around(50, 50);
        assert_eq!((e.text(), e.cursor()), ("", 0));
    }

    #[test]
    fn pending_text_is_shown_but_not_part_of_the_text() {
        let mut e = Edit::new("ab");
        e.left();
        e.set_pending("xy");
        assert_eq!(e.shown(), ("axyb".to_string(), 3, (1, 3)));
        assert_eq!(e.text(), "ab");
        e.set_pending("");
        assert_eq!(e.shown(), ("ab".to_string(), 1, (1, 1)));
    }

    #[test]
    fn a_long_text_is_told_in_part() {
        let mut e = Edit::new(&"ä".repeat(5000));
        for at in [0, 5001, 10000] {
            e.move_to(at);
            let (s, c) = e.surrounding();
            assert!(s.len() <= SURROUND_MAX);
            assert!(s.is_char_boundary(c as usize));
            assert!(e.before().ends_with(&s[..c as usize]));
            assert!(e.after().starts_with(&s[c as usize..]));
        }
    }

    #[test]
    fn written_words_are_set_apart() {
        let mut e = Edit::new("one three");
        e.move_to(3);
        e.insert_words("two");
        assert_eq!(e.text(), "one two three");
        e.move_to(8);
        e.insert_words("and");
        assert_eq!((e.text(), e.before()), ("one two and three", "one two and "));
    }
}
