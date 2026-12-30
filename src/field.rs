//! A line of text being typed, with the usual keys: arrows, Home, End, Shift to select, Ctrl for whole words,
//! Ctrl+A, C, X, V and Z.
use crate::win;
use windows::Win32::UI::Input::KeyboardAndMouse::*;

#[derive(Default, Clone)]
pub struct Field {
    pub text: String,
    pub caret: usize, // in letters, not bytes
    pub mark: usize, // the selection goes from here to the caret
    pub before: Vec<(String, usize)>, // for Ctrl+Z
}

impl Field {
    pub fn len(&self) -> usize {
        self.text.chars().count()
    }

    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    pub fn clear(&mut self) {
        *self = Field::default();
    }

    pub fn selection(&self) -> (usize, usize) {
        (self.caret.min(self.mark), self.caret.max(self.mark))
    }

    pub fn select_all(&mut self) {
        (self.mark, self.caret) = (0, self.len());
    }

    fn picked(&self) -> String {
        let (a, b) = self.selection();
        self.text.chars().skip(a).take(b - a).collect()
    }

    /// Puts `new` in place of the selection. Control characters are left out, and so is what goes beyond `most` letters.
    fn put(&mut self, new: &str, most: usize) -> bool {
        let (a, b) = self.selection();
        let room = most.saturating_sub(self.len() - (b - a));
        let new: Vec<char> = new.chars().filter(|c| !c.is_control()).take(room).collect();
        if new.is_empty() && a == b {
            return false;
        }
        self.before.push((self.text.clone(), self.caret));
        let old: Vec<char> = self.text.chars().collect();
        self.text = old[..a].iter().chain(&new).chain(&old[b..]).collect();
        self.caret = a + new.len();
        self.mark = self.caret;
        true
    }

    /// Where the caret lands one letter or one word further.
    fn next(&self, back: bool, word: bool) -> usize {
        let t: Vec<char> = self.text.chars().collect();
        let mut i = self.caret;
        match (back, word) {
            (true, false) => i.saturating_sub(1),
            (false, false) => (i + 1).min(t.len()),
            (true, true) => {
                while i > 0 && t[i - 1] == ' ' { i -= 1 }
                while i > 0 && t[i - 1] != ' ' { i -= 1 }
                i
            }
            (false, true) => {
                while i < t.len() && t[i] != ' ' { i += 1 }
                while i < t.len() && t[i] == ' ' { i += 1 }
                i
            }
        }
    }

    fn erase(&mut self, back: bool, word: bool) -> bool {
        if self.caret == self.mark {
            self.mark = self.next(back, word);
        }
        self.put("", usize::MAX)
    }

    /// A typed character, as WM_CHAR brings it. Says whether the text changed. A secret text cannot be copied out.
    pub fn typed(&mut self, c: char, most: usize, secret: bool) -> bool {
        match c {
            '\u{8}' => self.erase(true, false),
            '\u{7F}' => self.erase(true, true),
            '\u{1}' => { // Ctrl+A
                self.select_all();
                false
            }
            '\u{3}' | '\u{18}' if secret || self.caret == self.mark => false,
            '\u{3}' => {
                win::copy(&self.picked());
                false
            }
            '\u{18}' => {
                win::copy(&self.picked());
                self.put("", most)
            }
            '\u{16}' => win::pasted().is_some_and(|t| self.put(&t, most)),
            '\u{1A}' => self.before.pop().map(|(text, at)| {
                (self.text, self.caret, self.mark) = (text, at, at);
            }).is_some(),
            c if c.is_control() => false,
            c => self.put(c.encode_utf8(&mut [0; 4]), most),
        }
    }

    /// A key that types nothing. None if it is not one of ours, else whether the text changed.
    pub fn key(&mut self, k: VIRTUAL_KEY, ctrl: bool, shift: bool) -> Option<bool> {
        let (a, b) = self.selection();
        let to = match k {
            VK_DELETE => return Some(self.erase(false, ctrl)),
            VK_LEFT if a != b && !shift && !ctrl => a,
            VK_RIGHT if a != b && !shift && !ctrl => b,
            VK_LEFT => self.next(true, ctrl),
            VK_RIGHT => self.next(false, ctrl),
            VK_HOME => 0,
            VK_END => self.len(),
            _ => return None,
        };
        self.caret = to;
        if !shift {
            self.mark = to;
        }
        Some(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edits_like_any_text_box() {
        let mut f = Field::default();
        let write = |f: &mut Field, t: &str| t.chars().for_each(|c| _ = f.typed(c, 20, false));
        write(&mut f, "žalia lapė");
        assert!(f.typed('\u{7F}', 20, false)); // a word back
        assert_eq!(f.text, "žalia ");
        f.typed('\u{1}', 20, false);
        assert_eq!(f.selection(), (0, 6));
        write(&mut f, "ab"); // replaces all of it
        assert_eq!((f.text.as_str(), f.caret), ("ab", 2));
        f.key(VK_LEFT, false, true);
        assert!(f.key(VK_DELETE, false, false) == Some(true) && f.text == "a");
        assert!(f.typed('\u{1A}', 20, false) && f.text == "ab");
        f.key(VK_HOME, false, false);
        assert!(!f.typed('\u{8}', 20, false)); // nothing before it
        write(&mut f, &"x".repeat(30));
        assert_eq!((f.len(), f.caret), (20, 18));
        assert_eq!(f.key(VK_UP, false, false), None);
    }
}
