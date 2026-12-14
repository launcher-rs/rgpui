use std::ops::Range;
use std::rc::Rc;

use crate::input_ui::decorations::{TextDecoration, normalize};
use crate::{Context, HighlightStyle, Hsla, Window};

use super::state::EditorState;

/// 搜索匹配项（字节范围）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SearchMatch {
    /// 匹配范围（字节偏移）。
    pub range: Range<usize>,
    /// 是否当前命中。
    pub current: bool,
}

impl SearchMatch {
    /// 创建普通匹配项。
    pub fn new(range: Range<usize>) -> Self {
        Self {
            range,
            current: false,
        }
    }

    /// 标记为当前命中。
    pub fn current(mut self) -> Self {
        self.current = true;
        self
    }
}

/// 宿主搜索匹配器：按当前文本返回匹配结果。
pub trait SearchMatcher {
    /// 计算搜索匹配结果。
    fn matches(&self, text: &ropey::Rope) -> Vec<SearchMatch>;
}

/// 函数式搜索匹配器。
pub struct FnSearchMatcher<F>(pub F);

impl<F> SearchMatcher for FnSearchMatcher<F>
where
    F: Fn(&ropey::Rope) -> Vec<SearchMatch>,
{
    fn matches(&self, text: &ropey::Rope) -> Vec<SearchMatch> {
        (self.0)(text)
    }
}

/// 搜索状态（宿主匹配器 + 共享匹配结果）。
#[derive(Clone, Default)]
pub struct SearchState {
    matcher: Option<Rc<dyn SearchMatcher>>,
    matches: Vec<SearchMatch>,
}

impl SearchState {
    /// 设置宿主搜索匹配器。
    pub fn set_matcher(&mut self, matcher: Option<Rc<dyn SearchMatcher>>) {
        self.matcher = matcher;
    }

    /// 直接设置匹配结果（与匹配器共用同一份结果）。
    pub fn set_matches(&mut self, matches: Vec<SearchMatch>) {
        self.matches = matches;
    }

    /// 当前匹配结果。
    pub fn matches(&self) -> &[SearchMatch] {
        &self.matches
    }

    /// 使用当前匹配器刷新结果；无匹配器时保持现有结果不变。
    pub fn refresh(&mut self, text: &ropey::Rope) -> bool {
        let Some(matcher) = &self.matcher else {
            return false;
        };
        self.matches = matcher.matches(text);
        true
    }

    /// 替换单个匹配项的范围文本；返回被替换的范围。
    pub fn match_range(&self, index: usize) -> Option<Range<usize>> {
        self.matches.get(index).map(|m| m.range.clone())
    }
}

impl EditorState {
    /// 设置宿主搜索匹配器（`None` 清除匹配器，不清空现有结果）。
    pub fn set_search_matcher(
        &mut self,
        matcher: Option<Rc<dyn SearchMatcher>>,
        cx: &mut Context<Self>,
    ) {
        self.search.set_matcher(matcher);
        cx.notify();
    }

    /// 直接设置搜索匹配结果（高亮与 minimap 共用同一份结果）。
    pub fn set_search_matches(&mut self, matches: Vec<SearchMatch>, cx: &mut Context<Self>) {
        self.search.set_matches(matches);
        self.sync_search_decorations(cx);
        cx.notify();
    }

    /// 当前搜索匹配结果。
    pub fn search_matches(&self) -> &[SearchMatch] {
        self.search.matches()
    }

    /// 使用当前宿主搜索匹配器刷新匹配结果；返回是否实际刷新。
    pub fn refresh_search_matches(&mut self, cx: &mut Context<Self>) -> bool {
        let text = self.input.read_with(cx, |state, _| state.text().clone());
        let refreshed = self.search.refresh(&text);
        if refreshed {
            self.sync_search_decorations(cx);
            cx.notify();
        }
        refreshed
    }

    /// 替换单个搜索匹配项（一次撤销单元）。
    pub fn replace_search_match(
        &mut self,
        index: usize,
        replacement: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(range) = self.search.match_range(index) else {
            return false;
        };
        self.input.update(cx, |state, cx| {
            state.apply_edits(&[(range, replacement.to_string())], window, cx);
        });
        // 优先用匹配器刷新；无匹配器时移除已替换项，保持共享结果一致。
        if !self.refresh_search_matches(cx) {
            if index < self.search.matches().len() {
                let mut matches = self.search.matches().to_vec();
                matches.remove(index);
                self.search.set_matches(matches);
            }
            self.sync_search_decorations(cx);
            cx.notify();
        }
        true
    }

    fn sync_search_decorations(&mut self, cx: &mut Context<Self>) {
        let matches = self.search.matches().to_vec();
        let (text, existing) = self.input.read_with(cx, |state, _| {
            (state.text().clone(), self.search_decoration.clone())
        });
        let decorations: Vec<TextDecoration> = matches
            .iter()
            .map(|m| {
                let color: Hsla = if m.current {
                    crate::hsla(45.0 / 360.0, 0.9, 0.55, 0.45)
                } else {
                    crate::hsla(45.0 / 360.0, 0.8, 0.55, 0.25)
                };
                TextDecoration::new(
                    m.range.clone(),
                    HighlightStyle {
                        background_color: Some(color),
                        ..Default::default()
                    },
                )
            })
            .collect();
        let decorations = normalize(&text, decorations);
        if let Some(collection) = existing {
            let changed = self.input.update(cx, |state, _| {
                collection.set_in_place(&mut state.core.decorations, decorations)
            });
            if !changed {
                // 仍确保集合存在。
            }
        } else {
            let created = self.input.update(cx, |state, cx| {
                if decorations.is_empty() {
                    None
                } else {
                    Some(state.create_decorations_collection(decorations, cx))
                }
            });
            if let Some(collection) = created {
                self.search_decoration = Some(collection);
            }
        }
        if self.search_decoration.is_some() && self.search.matches().is_empty() {
            // 清空时移除装饰内容。
            if let Some(collection) = self.search_decoration.clone() {
                let _ = self.input.update(cx, |state, _| {
                    collection.set_in_place(&mut state.core.decorations, Vec::new())
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::AppContext as _;
    use crate::input_ui::editor::EditorState;

    struct Probe {
        state: crate::Entity<EditorState>,
    }

    impl crate::Render for Probe {
        fn render(
            &mut self,
            _window: &mut Window,
            _cx: &mut Context<Self>,
        ) -> impl crate::IntoElement {
            crate::div()
        }
    }

    #[rgpui::test]
    fn search_matches_are_shared_and_replaceable(cx: &mut crate::TestAppContext) {
        let (probe, cx) = cx.add_window_view(|window, cx| Probe {
            state: cx.new(|cx| EditorState::new(window, cx, "hello hello")),
        });
        let editor = probe.read_with(cx, |p, _| p.state.clone());
        cx.update(|_, cx| {
            editor.update(cx, |state, cx| {
                state.set_search_matches(
                    vec![SearchMatch::new(0..5), SearchMatch::new(6..11).current()],
                    cx,
                );
            });
        });
        let matches = editor.read_with(cx, |s, _| s.search_matches().to_vec());
        assert_eq!(matches.len(), 2);
        assert!(matches[1].current);

        cx.update(|window, cx| {
            editor.update(cx, |state, cx| {
                let ok = state.replace_search_match(0, "world", window, cx);
                assert!(ok);
            });
        });
        let text = editor.read_with(cx, |s, cx| s.text(cx));
        assert_eq!(text, "world hello");
    }
}
