//! Bounded undo history.
//!
//! Commands are deltas, never full snapshots. The history enforces a byte
//! budget and a step limit; the oldest steps are evicted first. The newest
//! step is always kept even if it alone exceeds the budget.

use std::collections::VecDeque;

/// An undoable delta applied to some context `C` (usually the scene).
pub trait Command<C> {
    fn undo(&mut self, ctx: &mut C) -> Result<(), String>;
    fn redo(&mut self, ctx: &mut C) -> Result<(), String>;
    /// Heap + inline bytes held by this command.
    fn size_bytes(&self) -> usize;
    fn label(&self) -> &str;
}

pub struct History<C, T: Command<C>> {
    undo: VecDeque<T>,
    redo: Vec<T>,
    undo_bytes: usize,
    redo_bytes: usize,
    budget_bytes: usize,
    max_steps: usize,
    evicted: u64,
    _ctx: std::marker::PhantomData<fn(&mut C)>,
}

impl<C, T: Command<C>> History<C, T> {
    pub fn new(budget_bytes: usize, max_steps: usize) -> Self {
        Self {
            undo: VecDeque::new(),
            redo: Vec::new(),
            undo_bytes: 0,
            redo_bytes: 0,
            budget_bytes,
            max_steps: max_steps.max(1),
            evicted: 0,
            _ctx: std::marker::PhantomData,
        }
    }

    pub fn set_limits(&mut self, budget_bytes: usize, max_steps: usize) {
        self.budget_bytes = budget_bytes;
        self.max_steps = max_steps.max(1);
        self.enforce();
    }

    /// Record an already-applied command.
    pub fn push(&mut self, cmd: T) {
        self.redo.clear();
        self.redo_bytes = 0;
        self.undo_bytes += cmd.size_bytes();
        self.undo.push_back(cmd);
        self.enforce();
    }

    fn enforce(&mut self) {
        while self.undo.len() > 1
            && (self.undo_bytes + self.redo_bytes > self.budget_bytes || self.undo.len() > self.max_steps)
        {
            if let Some(old) = self.undo.pop_front() {
                self.undo_bytes -= old.size_bytes();
                self.evicted += 1;
            }
        }
    }

    pub fn undo(&mut self, ctx: &mut C) -> Option<Result<String, String>> {
        let mut cmd = self.undo.pop_back()?;
        self.undo_bytes -= cmd.size_bytes();
        let label = cmd.label().to_string();
        match cmd.undo(ctx) {
            Ok(()) => {
                self.redo_bytes += cmd.size_bytes();
                self.redo.push(cmd);
                Some(Ok(label))
            }
            Err(e) => {
                // A failed undo means history no longer matches the scene; drop it.
                self.clear();
                Some(Err(format!("Undo '{label}' failed: {e}. History cleared.")))
            }
        }
    }

    pub fn redo(&mut self, ctx: &mut C) -> Option<Result<String, String>> {
        let mut cmd = self.redo.pop()?;
        self.redo_bytes -= cmd.size_bytes();
        let label = cmd.label().to_string();
        match cmd.redo(ctx) {
            Ok(()) => {
                self.undo_bytes += cmd.size_bytes();
                self.undo.push_back(cmd);
                Some(Ok(label))
            }
            Err(e) => {
                self.clear();
                Some(Err(format!("Redo '{label}' failed: {e}. History cleared.")))
            }
        }
    }

    pub fn clear(&mut self) {
        self.undo.clear();
        self.redo.clear();
        self.undo_bytes = 0;
        self.redo_bytes = 0;
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }
    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }
    pub fn undo_steps(&self) -> usize {
        self.undo.len()
    }
    pub fn redo_steps(&self) -> usize {
        self.redo.len()
    }
    pub fn bytes(&self) -> usize {
        self.undo_bytes + self.redo_bytes
    }
    pub fn budget_bytes(&self) -> usize {
        self.budget_bytes
    }
    pub fn evicted_steps(&self) -> u64 {
        self.evicted
    }
    pub fn last_label(&self) -> Option<&str> {
        self.undo.back().map(|c| c.label())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Add(i64, usize);
    impl Command<i64> for Add {
        fn undo(&mut self, c: &mut i64) -> Result<(), String> {
            *c -= self.0;
            Ok(())
        }
        fn redo(&mut self, c: &mut i64) -> Result<(), String> {
            *c += self.0;
            Ok(())
        }
        fn size_bytes(&self) -> usize {
            self.1
        }
        fn label(&self) -> &str {
            "add"
        }
    }

    #[test]
    fn undo_redo_and_budget() {
        let mut v = 0i64;
        let mut h: History<i64, Add> = History::new(100, 10);
        for i in 1..=5 {
            v += i;
            h.push(Add(i, 30));
        }
        // Budget 100 bytes at 30 bytes each keeps 3 steps.
        assert_eq!(h.undo_steps(), 3);
        assert_eq!(h.evicted_steps(), 2);
        h.undo(&mut v).unwrap().unwrap();
        assert_eq!(v, 15 - 5);
        h.redo(&mut v).unwrap().unwrap();
        assert_eq!(v, 15);
        // Oversized single command is still kept.
        h.push(Add(1, 1000));
        assert_eq!(h.undo_steps(), 1);
    }
}
