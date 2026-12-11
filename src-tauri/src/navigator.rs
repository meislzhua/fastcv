//! 导航状态机：当前位置、循环切换、按文件记忆条目下标。

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use crate::actions::NavAction;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Navigator {
    file_index: usize,
    item_index: usize,
    /// 每个文件最后一次停留的条目下标，切走再切回时恢复。
    memory: HashMap<PathBuf, usize>,
}

fn wrap(index: usize, len: usize) -> usize {
    if len == 0 { 0 } else { index % len }
}

impl Navigator {
    pub fn new() -> Self {
        Self::default()
    }

    /// `(当前文件下标, 当前条目下标)`
    pub fn position(&self) -> (usize, usize) {
        (self.file_index, self.item_index)
    }

    /// 文件内循环切换条目（末尾→开头、开头→末尾）；空文件停在 0。
    pub fn move_item(&mut self, action: NavAction, item_len: usize) {
        match action {
            NavAction::PrevItem => {
                self.item_index = if item_len == 0 {
                    0
                } else {
                    (self.item_index + item_len - 1) % item_len
                };
            }
            NavAction::NextItem => self.item_index = wrap(self.item_index + 1, item_len),
            NavAction::PrevFile | NavAction::NextFile => {}
        }
    }

    /// 在文件列表内循环切换；切换后恢复目标文件记住的条目下标。
    pub fn move_file(
        &mut self,
        action: NavAction,
        files: &[PathBuf],
        item_len: impl Fn(usize) -> usize,
    ) {
        if files.is_empty() {
            self.file_index = 0;
            self.item_index = 0;
            return;
        }
        let count = files.len();
        let target = match action {
            NavAction::PrevFile => (self.file_index + count - 1) % count,
            NavAction::NextFile => (self.file_index + 1) % count,
            NavAction::PrevItem | NavAction::NextItem => self.file_index,
        };
        self.jump_to_file(target, files, &item_len);
    }

    /// 直接选中某个文件（页面文件列表的「切换」）。
    pub fn select_file(
        &mut self,
        index: usize,
        files: &[PathBuf],
        item_len: impl Fn(usize) -> usize,
    ) {
        if files.is_empty() {
            self.file_index = 0;
            self.item_index = 0;
            return;
        }
        let target = index.min(files.len() - 1);
        self.jump_to_file(target, files, &item_len);
    }

    fn jump_to_file(
        &mut self,
        target: usize,
        files: &[PathBuf],
        item_len: &impl Fn(usize) -> usize,
    ) {
        if target == self.file_index {
            return;
        }
        if let Some(path) = files.get(self.file_index) {
            self.memory.insert(path.clone(), self.item_index);
        }
        self.file_index = target;
        let len = item_len(target);
        let remembered = files
            .get(target)
            .and_then(|p| self.memory.get(p))
            .copied()
            .unwrap_or(0);
        self.item_index = wrap(remembered, len);
    }

    /// 文件列表 / 条目数量变化后把位置拉回合法范围（数量变小时停在新的末尾，不绕回）。
    pub fn clamp(&mut self, file_count: usize, item_len: impl Fn(usize) -> usize) {
        if self.file_index >= file_count {
            self.file_index = file_count.saturating_sub(1);
        }
        let len = item_len(self.file_index);
        if self.item_index >= len {
            self.item_index = len.saturating_sub(1);
        }
    }

    /// 把当前条目下标记为某个值（越界时取模）。
    pub fn set_item_index(&mut self, index: usize, item_len: usize) {
        self.item_index = wrap(index, item_len);
    }

    pub fn forget_file(&mut self, path: &Path) {
        self.memory.remove(path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn files(n: usize) -> Vec<PathBuf> {
        (0..n)
            .map(|i| PathBuf::from(format!("/{i}.json")))
            .collect()
    }

    fn lens(v: &[usize]) -> impl Fn(usize) -> usize + '_ {
        move |i| v.get(i).copied().unwrap_or(0)
    }

    /// N-1 条目循环切换；空文件不越界。
    #[test]
    fn n1_item_wrap() {
        let mut nav = Navigator::new();
        nav.move_item(NavAction::NextItem, 0);
        assert_eq!(nav.position(), (0, 0));
        nav.move_item(NavAction::PrevItem, 0);
        assert_eq!(nav.position(), (0, 0));
        nav.move_item(NavAction::NextItem, 3);
        nav.move_item(NavAction::NextItem, 3);
        nav.move_item(NavAction::NextItem, 3);
        assert_eq!(nav.position(), (0, 0));
        nav.move_item(NavAction::PrevItem, 3);
        assert_eq!(nav.position(), (0, 2));
    }

    /// N-2 文件循环切换 + 按文件记忆下标。
    #[test]
    fn n2_file_memory() {
        let f = files(3);
        let l = lens(&[2, 1, 5]);
        let mut nav = Navigator::new();
        nav.move_item(NavAction::NextItem, 2);
        assert_eq!(nav.position(), (0, 1));
        nav.move_file(NavAction::NextFile, &f, &l);
        assert_eq!(nav.position(), (1, 0));
        nav.move_file(NavAction::NextFile, &f, &l);
        assert_eq!(nav.position(), (2, 0));
        nav.move_item(NavAction::NextItem, 5);
        nav.move_item(NavAction::NextItem, 5);
        assert_eq!(nav.position(), (2, 2));
        nav.move_file(NavAction::NextFile, &f, &l); // 绕回第 0 个
        assert_eq!(nav.position(), (0, 1));
        nav.move_file(NavAction::PrevFile, &f, &l);
        assert_eq!(nav.position(), (2, 2));
    }

    /// N-3 文件切换后记住的下标超出长度时取模；clamp 把越界位置拉回（变小时停在末尾）。
    #[test]
    fn n3_memory_mod_and_clamp() {
        let f = files(2);
        let l = lens(&[10, 3]);
        let mut nav = Navigator::new();
        nav.set_item_index(9, 10);
        nav.move_file(NavAction::NextFile, &f, &l);
        nav.move_file(NavAction::PrevFile, &f, &l);
        assert_eq!(nav.position(), (0, 9));
        // 第 0 个文件缩到 4 条：停在新的末尾
        let l = lens(&[4, 3]);
        nav.clamp(2, &l);
        assert_eq!(nav.position(), (0, 3));
        // 文件被移除到只剩 1 个
        nav.clamp(1, &l);
        assert_eq!(nav.position(), (0, 3));
        nav.clamp(0, lens(&[]));
        assert_eq!(nav.position(), (0, 0));
    }

    /// N-4 只有一个文件时切换文件不改变位置。
    #[test]
    fn n4_single_file_unchanged() {
        let f = files(1);
        let mut nav = Navigator::new();
        nav.move_file(NavAction::NextFile, &f, lens(&[3]));
        assert_eq!(nav.position(), (0, 0));
        nav.select_file(0, &f, lens(&[3]));
        assert_eq!(nav.position(), (0, 0));
        nav.select_file(7, &f, lens(&[3]));
        assert_eq!(nav.position(), (0, 0));
    }
}
