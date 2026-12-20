//! 文本输入组件（仓库内唯一的输入实现）。
//!
//! 背景（报告 §5.6）：gpui 0.3.0 只提供文本输入**协议**，没有上层输入实体——
//! `EntityInputHandler` + `ElementInputHandler`（见 `gpui-0.3.0/src/input.rs`），
//! 社区 `gpui-component` 要求 `gpui >= 0.3.10`，与本仓库锁定的 0.3.0 类型不兼容。
//! 因此这里按官方协议实现一个**唯一的**输入实体，替换掉原先散落在 `root.rs` 里的
//! 自绘光标 / 全选底色 / 水平滚动 / 按键分支：
//!
//! - 文字、选区底色、IME 组字下划线都交给官方 `StyledText`（`with_highlights`）绘制；
//! - 光标位置由 `WindowTextSystem::shape_line` 的 `x_for_index` 计算，不再按字符宽度估算；
//! - 编辑模型（[`TextModel`]）只做「字符索引 + 选区」的纯逻辑，可被单元测试直接覆盖；
//! - 平台 IME、剪贴板、输入法候选窗走官方输入协议（`Window::handle_input`）。
//!
//! 语义：密码字段只渲染圆点、复制/剪切被拒绝；禁用态不响应按键与鼠标；
//! Enter / Esc / Tab 不在这里消费，交给上层做提交、取消与焦点切换。

use std::cell::Cell;
use std::ops::Range;
use std::rc::Rc;

use gpui::prelude::*;
use gpui::{
    div, font, px, Bounds, ClipboardItem, Context, ElementInputHandler, EntityInputHandler,
    EventEmitter, FocusHandle, HighlightStyle, IntoElement, KeyDownEvent, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Point, Render, SharedString, StyledText,
    TextRun, UTF16Selection, UnderlineStyle, Window,
};

use crate::theme::{sizes, LIGHT};

/// 输入框文字尺寸（px）。
const FONT_SIZE: f32 = 13.0;
/// 输入框高度（px），与设计规格里的控件高度一致。
const INPUT_HEIGHT: f32 = 32.0;
/// 输入框左右内边距（px）。
const PADDING_X: f32 = 10.0;
/// 边框宽度（px）。
const BORDER: f32 = 1.0;
/// 光标宽度（px）。
const CARET_WIDTH: f32 = 1.5;
/// 光标高度（px）。
const CARET_HEIGHT: f32 = 15.0;
/// 光标滚动时留出的余量（px）。
const CARET_INSET: f32 = 4.0;
/// 密码回显圆点。
const SECRET_CHAR: char = '•';
/// 单个输入框允许的最大字符数（LS-B3-03）。
///
/// 粘贴超长文本后逐键编辑与每帧排版都与长度线性相关，没有上限会明显卡顿；
/// 这里统一截断而不是拒绝，超出部分直接丢弃（与系统输入框的「截断」语义一致）。
pub const MAX_INPUT_CHARS: usize = 4096;

/// 输入内容变化事件。
///
/// **不携带文本**（LS-B3-02）：密码字段的明文不能经事件副本在订阅方再留一份，
/// 订阅方需要内容时直接读实体（`input.read(cx).text()`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextInputEvent {
    Changed,
}

/// 单行文本编辑模型：文本 + 选区，全部按**字符**索引（不是字节、不是 UTF-16）。
#[derive(Debug, Clone)]
pub struct TextModel {
    text: String,
    /// 选区起点（`anchor == cursor` 表示没有选区）。
    anchor: usize,
    /// 光标位置。
    cursor: usize,
    /// IME 组字范围（字符索引）。
    marked: Option<Range<usize>>,
    /// 字符上限：超出部分截断（LS-B3-03）。
    limit: usize,
}

impl Default for TextModel {
    fn default() -> Self {
        Self {
            text: String::new(),
            anchor: 0,
            cursor: 0,
            marked: None,
            limit: MAX_INPUT_CHARS,
        }
    }
}

impl TextModel {
    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn char_len(&self) -> usize {
        self.text.chars().count()
    }

    pub fn cursor(&self) -> usize {
        self.cursor
    }

    pub fn selection(&self) -> Range<usize> {
        self.anchor.min(self.cursor)..self.anchor.max(self.cursor)
    }

    pub fn has_selection(&self) -> bool {
        self.anchor != self.cursor
    }

    pub fn marked(&self) -> Option<Range<usize>> {
        self.marked.clone()
    }

    pub fn selected_text(&self) -> String {
        self.slice(self.selection())
    }

    fn slice(&self, range: Range<usize>) -> String {
        self.text
            .chars()
            .skip(range.start)
            .take(range.end.saturating_sub(range.start))
            .collect()
    }

    fn byte(&self, char_index: usize) -> usize {
        byte_index(&self.text, char_index)
    }

    /// 整体替换文本（外部赋值），光标放到末尾；超过上限的部分截断。
    pub fn set_text(&mut self, text: impl Into<String>) {
        let text: String = text.into();
        self.text = truncate_chars(&text, self.limit).to_string();
        let end = self.char_len();
        self.anchor = end;
        self.cursor = end;
        self.marked = None;
    }

    /// 抹掉文本内容（含缓冲区覆盖），只保留编辑状态为「空」。
    ///
    /// 密码字段提交、失焦或析构时调用（LS-B3-02）。
    pub fn wipe(&mut self) {
        lumen_core::wipe_secret(&mut self.text);
        self.anchor = 0;
        self.cursor = 0;
        self.marked = None;
    }

    /// 文本超过字符上限时截断尾部，并把光标/锚点/组字范围收回范围内（LS-B3-03）。
    fn truncate_tail(&mut self) {
        if self.char_len() > self.limit {
            let keep = byte_index(&self.text, self.limit);
            self.text.truncate(keep);
        }
        let len = self.char_len();
        self.cursor = self.cursor.min(len);
        self.anchor = self.anchor.min(len);
        self.marked = None;
    }

    pub fn select_all(&mut self) {
        self.anchor = 0;
        self.cursor = self.char_len();
        self.marked = None;
    }

    pub fn insert(&mut self, text: &str) {
        // 先按上限截断再插入：粘贴 1 MB 内容也只走一次有界拷贝（LS-B3-03）。
        let text = single_line(truncate_chars(text, self.limit));
        self.delete_selection();
        let room = self.limit.saturating_sub(self.char_len());
        let text = truncate_chars(&text, room);
        let at = self.byte(self.cursor);
        self.text.insert_str(at, text);
        self.cursor += text.chars().count();
        self.anchor = self.cursor;
        self.marked = None;
    }

    pub fn delete_backward(&mut self) {
        if self.delete_selection() {
            return;
        }
        if self.cursor == 0 {
            return;
        }
        let end = self.byte(self.cursor);
        let start = self.byte(self.cursor - 1);
        self.text.replace_range(start..end, "");
        self.cursor -= 1;
        self.anchor = self.cursor;
    }

    pub fn delete_forward(&mut self) {
        if self.delete_selection() {
            return;
        }
        if self.cursor >= self.char_len() {
            return;
        }
        let start = self.byte(self.cursor);
        let end = self.byte(self.cursor + 1);
        self.text.replace_range(start..end, "");
    }

    /// Ctrl/Cmd+Backspace：删除光标前的一个词（连续非空白）。
    pub fn delete_word_backward(&mut self) {
        if self.delete_selection() {
            return;
        }
        let chars: Vec<char> = self.text.chars().collect();
        let end = self.cursor.min(chars.len());
        let mut start = end;
        while start > 0 && chars[start - 1].is_whitespace() {
            start -= 1;
        }
        while start > 0 && !chars[start - 1].is_whitespace() {
            start -= 1;
        }
        if start == end {
            return;
        }
        let (begin, finish) = (self.byte(start), self.byte(end));
        self.text.replace_range(begin..finish, "");
        self.cursor = start;
        self.anchor = start;
    }

    /// Ctrl/Cmd+Delete：删除光标后的一个词。
    pub fn delete_word_forward(&mut self) {
        if self.delete_selection() {
            return;
        }
        let chars: Vec<char> = self.text.chars().collect();
        let start = self.cursor.min(chars.len());
        let mut end = start;
        while end < chars.len() && chars[end].is_whitespace() {
            end += 1;
        }
        while end < chars.len() && !chars[end].is_whitespace() {
            end += 1;
        }
        if start == end {
            return;
        }
        let (begin, finish) = (self.byte(start), self.byte(end));
        self.text.replace_range(begin..finish, "");
    }

    pub fn move_to(&mut self, index: usize, extend: bool) {
        self.cursor = index.min(self.char_len());
        if !extend {
            self.anchor = self.cursor;
        }
        self.marked = None;
    }

    pub fn move_horizontal(&mut self, delta: isize, extend: bool) {
        // 有选区且不扩展：左右键先收起选区（与系统输入框一致）。
        if !extend && self.has_selection() {
            let selection = self.selection();
            self.move_to(
                if delta < 0 {
                    selection.start
                } else {
                    selection.end
                },
                false,
            );
            return;
        }
        let next = (self.cursor as isize + delta).clamp(0, self.char_len() as isize) as usize;
        self.move_to(next, extend);
    }

    /// Ctrl/Cmd+左右：按词移动。
    pub fn move_word(&mut self, delta: isize, extend: bool) {
        let chars: Vec<char> = self.text.chars().collect();
        let mut index = self.cursor.min(chars.len());
        if delta < 0 {
            while index > 0 && chars[index - 1].is_whitespace() {
                index -= 1;
            }
            while index > 0 && !chars[index - 1].is_whitespace() {
                index -= 1;
            }
        } else {
            while index < chars.len() && !chars[index].is_whitespace() {
                index += 1;
            }
            while index < chars.len() && chars[index].is_whitespace() {
                index += 1;
            }
        }
        self.move_to(index, extend);
    }

    pub fn home(&mut self, extend: bool) {
        self.move_to(0, extend);
    }

    pub fn end(&mut self, extend: bool) {
        let len = self.char_len();
        self.move_to(len, extend);
    }

    /// 用 UTF-16 范围替换文本（平台输入法/粘贴走这里），返回插入的字符范围。
    pub fn replace_utf16(&mut self, range: Option<Range<usize>>, text: &str) -> Range<usize> {
        let text = single_line(truncate_chars(text, self.limit));
        let (start, end) = match range {
            Some(range) => {
                let start = self.utf16_to_char(range.start);
                let end = self.utf16_to_char(range.end).max(start);
                (start, end)
            }
            None => {
                let selection = self.selection();
                (selection.start, selection.end)
            }
        };
        let (begin, finish) = (self.byte(start), self.byte(end.min(self.char_len())));
        self.text.replace_range(begin..finish, &text);
        let inserted = start..start + text.chars().count();
        self.cursor = inserted.end;
        self.anchor = self.cursor;
        self.marked = None;
        // 输入法可能一次性提交很长的一段文本：仍然以字符上限为准（LS-B3-03）。
        self.truncate_tail();
        inserted
    }

    pub fn set_marked(&mut self, marked: Option<Range<usize>>) {
        self.marked = marked;
    }

    pub fn char_to_utf16(&self, char_index: usize) -> usize {
        self.text
            .chars()
            .take(char_index)
            .map(char::len_utf16)
            .sum()
    }

    pub fn char_to_utf16_range(&self, range: Range<usize>) -> Range<usize> {
        self.char_to_utf16(range.start)..self.char_to_utf16(range.end)
    }

    pub fn utf16_to_char(&self, offset: usize) -> usize {
        let mut utf16 = 0;
        for (index, ch) in self.text.chars().enumerate() {
            if utf16 >= offset {
                return index;
            }
            utf16 += ch.len_utf16();
        }
        self.char_len()
    }

    pub fn text_for_utf16(&self, range: Range<usize>) -> String {
        let start = self.utf16_to_char(range.start);
        let end = self.utf16_to_char(range.end).max(start);
        self.slice(start..end)
    }

    fn delete_selection(&mut self) -> bool {
        if !self.has_selection() {
            return false;
        }
        let selection = self.selection();
        let (start, end) = (self.byte(selection.start), self.byte(selection.end));
        self.text.replace_range(start..end, "");
        self.cursor = selection.start;
        self.anchor = selection.start;
        true
    }
}

/// 单行输入：换行一律折成空格，避免多行文本破坏单行文本布局。
fn single_line(text: &str) -> String {
    text.replace(['\n', '\r'], " ")
}

/// 按字符数截断（不是字节），超限直接丢尾部（LS-B3-03）。
fn truncate_chars(text: &str, limit: usize) -> &str {
    match text.char_indices().nth(limit) {
        Some((byte, _)) => &text[..byte],
        None => text,
    }
}

/// 字符索引 → 字节索引（越界时收敛到末尾）。
pub fn byte_index(text: &str, char_index: usize) -> usize {
    text.char_indices()
        .nth(char_index)
        .map(|(byte, _)| byte)
        .unwrap_or(text.len())
}

/// 字节索引 → 字符索引。
fn char_index(text: &str, byte: usize) -> usize {
    let byte = byte.min(text.len());
    text[..byte].chars().count()
}

/// 文本区在窗口里的位置与可用宽度（预绘制阶段回填）。
#[derive(Clone, Copy, Default)]
struct InputMetrics {
    bounds: Bounds<Pixels>,
    viewport: Pixels,
}

/// 一个可编辑的文本输入框。
///
/// 所有输入框都是这个实体的实例；渲染、选区、光标、IME、剪贴板只有这一份实现。
pub struct TextInput {
    id: SharedString,
    model: TextModel,
    focus: FocusHandle,
    placeholder: SharedString,
    secret: bool,
    disabled: bool,
    /// 文本区实际位置与宽度（预绘制阶段回填）：滚动量与鼠标命中都用它。
    metrics: Rc<Cell<InputMetrics>>,
    /// 当前水平滚动量（渲染时计算，鼠标命中复用它）。
    scroll: Pixels,
    /// 是否正在拖拽选择。
    dragging: bool,
    /// 密码字段是否已封存：组件里的明文已抹掉，只按 [`Self::sealed_len`] 画圆点（LS-B3-02）。
    sealed: bool,
    /// 封存状态下要画的圆点个数（长度来自表单，不含明文）。
    sealed_len: usize,
}

impl EventEmitter<TextInputEvent> for TextInput {}

/// 实体析构时清零密码缓冲区（LS-B3-02）。
impl Drop for TextInput {
    fn drop(&mut self) {
        if self.secret {
            self.model.wipe();
        }
    }
}

impl TextInput {
    pub fn new(
        id: &'static str,
        focus: FocusHandle,
        placeholder: &'static str,
        secret: bool,
        _cx: &mut Context<Self>,
    ) -> Self {
        tracing::debug!(input = id, "输入组件就绪");
        Self {
            id: id.into(),
            model: TextModel::default(),
            focus,
            placeholder: placeholder.into(),
            secret,
            disabled: false,
            metrics: Rc::new(Cell::new(InputMetrics {
                bounds: Bounds::default(),
                // 首帧还没拿到布局宽度：给一个常见宽度，避免长文本被推到看不见的位置。
                viewport: px(240.0),
            })),
            scroll: px(0.0),
            dragging: false,
            sealed: false,
            sealed_len: 0,
        }
    }

    pub fn text(&self) -> &str {
        self.model.text()
    }

    pub fn focus_handle(&self) -> FocusHandle {
        self.focus.clone()
    }

    /// 是否是密码字段（只显示圆点、禁止复制）。
    pub fn is_secret(&self) -> bool {
        self.secret
    }

    /// 外部赋值（不触发 `Changed` 事件，避免和表单回写形成环）。
    ///
    /// 密码字段替换内容前先覆盖旧缓冲区（LS-B3-02）。
    pub fn set_text(&mut self, text: impl Into<String>) {
        let text: String = text.into();
        if self.secret {
            self.model.wipe();
            self.sealed = false;
            self.sealed_len = 0;
        }
        self.model.set_text(text);
    }

    /// 封存密码字段：抹掉组件里的明文，只保留圆点个数（LS-B3-02）。
    ///
    /// `len` 是表单里该字段的字符数（`None` 表示字段已不存在，按 0 个圆点显示）。
    /// 封存是幂等的：同一帧重复调用不会反复改动缓冲区。
    pub fn seal_secret(&mut self, len: Option<usize>) {
        if !self.secret {
            return;
        }
        self.model.wipe();
        self.sealed = true;
        self.sealed_len = len.unwrap_or(0);
    }

    /// 解除封存：下一帧由「表单 → 组件」同步把内容灌回来。
    pub fn unseal_secret(&mut self) {
        self.sealed = false;
        self.sealed_len = 0;
    }

    pub fn is_sealed(&self) -> bool {
        self.sealed
    }

    /// 封存状态下应显示的圆点个数（不含明文）。
    pub fn sealed_len(&self) -> usize {
        self.sealed_len
    }

    /// 禁用态：不响应按键、鼠标与文本服务。
    pub fn set_disabled(&mut self, disabled: bool) {
        self.disabled = disabled;
    }

    pub fn is_disabled(&self) -> bool {
        self.disabled
    }

    /// 界面上真正显示的文本：密码字段用圆点一对一替换。
    ///
    /// 封存后明文已经抹掉，圆点个数改由 `sealed_len` 提供（LS-B3-02）。
    fn display_text(&self) -> String {
        if self.secret {
            let len = if self.sealed {
                self.sealed_len
            } else {
                self.model.char_len()
            };
            SECRET_CHAR.to_string().repeat(len)
        } else {
            self.model.text().to_string()
        }
    }

    fn shape(&self, display: &str, window: &Window) -> Option<gpui::ShapedLine> {
        if display.is_empty() {
            return None;
        }
        let run = TextRun {
            len: display.len(),
            font: font(".SystemUIFont"),
            color: LIGHT.primary_text().into(),
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        Some(window.text_system().shape_line(
            SharedString::from(display.to_string()),
            px(FONT_SIZE),
            &[run],
            None,
        ))
    }

    /// 水平滚动量：保证光标可见，同时不越过文本末尾。
    ///
    /// 宽度来自 [`Self::shape`] 的真实字形推进量（`ShapedLine::width`），不是估算值。
    fn scroll_offset(&self, line: Option<&gpui::ShapedLine>, caret_x: Pixels) -> Pixels {
        let available = self.metrics.get().viewport.max(px(8.0));
        let width = line.map(|line| line.width()).unwrap_or(px(0.0));
        let max = (width - available + px(CARET_INSET)).max(px(0.0));
        let needed = caret_x - available + px(CARET_INSET);
        needed.max(px(0.0)).min(max)
    }

    /// 选区 + IME 组字的高亮：切成互不重叠的字符区间，再映射成显示串的字节区间。
    fn highlights(&self, display: &str) -> Vec<(Range<usize>, HighlightStyle)> {
        let selection = self.model.selection();
        let marked = self.model.marked();
        let mut boundaries = vec![selection.start, selection.end];
        if let Some(marked) = &marked {
            boundaries.push(marked.start);
            boundaries.push(marked.end);
        }
        boundaries.sort_unstable();
        boundaries.dedup();

        let theme = LIGHT;
        let mut out = Vec::new();
        for pair in boundaries.windows(2) {
            let (start, end) = (pair[0], pair[1]);
            if start >= end {
                continue;
            }
            let selected =
                selection.start < selection.end && start >= selection.start && end <= selection.end;
            let composing = marked
                .as_ref()
                .is_some_and(|marked| start >= marked.start && end <= marked.end);
            if !selected && !composing {
                continue;
            }
            let mut style = HighlightStyle::default();
            if selected {
                style.background_color = Some(theme.selection().into());
            }
            if composing {
                style.underline = Some(UnderlineStyle {
                    thickness: px(1.0),
                    color: Some(theme.accent().into()),
                    wavy: false,
                });
            }
            out.push((byte_index(display, start)..byte_index(display, end), style));
        }
        out
    }

    /// 鼠标位置 → 字符索引。
    fn index_for_position(&self, position: Point<Pixels>, window: &Window) -> usize {
        let display = self.display_text();
        if display.is_empty() {
            return 0;
        }
        let Some(line) = self.shape(&display, window) else {
            return 0;
        };
        let x = position.x - self.metrics.get().bounds.origin.x + self.scroll;
        char_index(&display, line.closest_index_for_x(x))
    }

    fn emit_changed(&mut self, cx: &mut Context<Self>) {
        // 事件不带文本：订阅方直接读实体，避免密码明文多一份事件副本（LS-B3-02）。
        cx.emit(TextInputEvent::Changed);
        cx.notify();
    }

    fn copy(&self, cx: &mut Context<Self>) -> bool {
        // 密码字段禁止复制（LS-09）：连选区都不外泄。
        if self.secret || self.disabled || !self.model.has_selection() {
            return false;
        }
        let text = self.model.selected_text();
        if text.is_empty() {
            return false;
        }
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        true
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        if self.disabled {
            return;
        }
        let keystroke = &event.keystroke;
        let key = keystroke.key.as_str();
        let modifiers = keystroke.modifiers;
        // Enter / Esc / Tab 交给上层：提交、取消、切换字段。
        if matches!(key, "enter" | "escape" | "tab") {
            return;
        }
        let command = modifiers.control || modifiers.platform;
        if command {
            let handled = match key {
                "a" => {
                    self.model.select_all();
                    true
                }
                "c" => {
                    self.copy(cx);
                    true
                }
                "x" => {
                    let copied = self.copy(cx);
                    if copied {
                        self.model.delete_backward();
                    }
                    true
                }
                "v" => match cx.read_from_clipboard().and_then(|item| item.text()) {
                    Some(text) => {
                        self.model.insert(&text);
                        true
                    }
                    None => false,
                },
                "backspace" => {
                    self.model.delete_word_backward();
                    true
                }
                "delete" => {
                    self.model.delete_word_forward();
                    true
                }
                "left" => {
                    self.model.move_word(-1, modifiers.shift);
                    true
                }
                "right" => {
                    self.model.move_word(1, modifiers.shift);
                    true
                }
                "home" => {
                    self.model.home(modifiers.shift);
                    true
                }
                "end" => {
                    self.model.end(modifiers.shift);
                    true
                }
                _ => false,
            };
            if handled {
                cx.stop_propagation();
                self.emit_changed(cx);
            }
            return;
        }
        if modifiers.alt {
            return;
        }
        let handled = match key {
            "backspace" => {
                self.model.delete_backward();
                true
            }
            "delete" => {
                self.model.delete_forward();
                true
            }
            "left" => {
                self.model.move_horizontal(-1, modifiers.shift);
                true
            }
            "right" => {
                self.model.move_horizontal(1, modifiers.shift);
                true
            }
            "home" => {
                self.model.home(modifiers.shift);
                true
            }
            "end" => {
                self.model.end(modifiers.shift);
                true
            }
            _ => match keystroke.key_char.as_deref() {
                Some(text) if !text.is_empty() => {
                    self.model.insert(text);
                    true
                }
                _ => false,
            },
        };
        if handled {
            // 空格等键必须在这里截住，否则会冒泡成全局快捷键（预览）。
            cx.stop_propagation();
            self.emit_changed(cx);
        }
    }

    fn on_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.disabled {
            return;
        }
        window.focus(&self.focus, cx);
        self.dragging = true;
        let index = self.index_for_position(event.position, window);
        self.model.move_to(index, event.modifiers.shift);
        cx.stop_propagation();
        cx.notify();
    }

    fn on_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.dragging {
            return;
        }
        if event.pressed_button != Some(MouseButton::Left) {
            self.dragging = false;
            return;
        }
        let index = self.index_for_position(event.position, window);
        self.model.move_to(index, true);
        cx.notify();
    }

    fn on_mouse_up(
        &mut self,
        _event: &MouseUpEvent,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) {
        self.dragging = false;
    }
}

impl EntityInputHandler for TextInput {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        adjusted_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        let chars = {
            let start = self.model.utf16_to_char(range.start);
            let end = self.model.utf16_to_char(range.end).max(start);
            start..end
        };
        *adjusted_range = Some(self.model.char_to_utf16_range(chars.clone()));
        Some(self.model.text_for_utf16(range))
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let selection = self.model.selection();
        Some(UTF16Selection {
            range: self.model.char_to_utf16_range(selection),
            reversed: self.model.cursor < self.model.anchor,
        })
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        self.model
            .marked()
            .map(|marked| self.model.char_to_utf16_range(marked))
    }

    fn unmark_text(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if self.model.marked().is_some() {
            self.model.set_marked(None);
            cx.notify();
        }
    }

    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.disabled {
            return;
        }
        self.model.replace_utf16(range, text);
        self.emit_changed(cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        new_text: &str,
        _new_selected_range: Option<Range<usize>>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.disabled {
            return;
        }
        let inserted = self.model.replace_utf16(range, new_text);
        // 组字期间保留下划线；候选窗位置仍由系统 IME 负责。
        self.model.set_marked(Some(inserted));
        tracing::debug!(input = %self.id, "IME 组字");
        self.emit_changed(cx);
    }

    fn bounds_for_range(
        &mut self,
        _range_utf16: Range<usize>,
        element_bounds: Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        Some(element_bounds)
    }

    fn character_index_for_point(
        &mut self,
        point: Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        Some(
            self.model
                .char_to_utf16(self.index_for_position(point, _window)),
        )
    }

    fn text_length_utf16(
        &mut self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        Some(self.model.char_to_utf16(self.model.char_len()))
    }

    fn accepts_text_input(&self, _window: &mut Window, _cx: &mut Context<Self>) -> bool {
        !self.disabled
    }
}

impl Render for TextInput {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = LIGHT;
        let focused = self.focus.is_focused(window) && !self.disabled;
        let display = self.display_text();
        let caret_index = self.model.cursor().min(display.chars().count());
        let shaped = self.shape(&display, window);
        let caret_x = shaped
            .as_ref()
            .map(|line| line.x_for_index(byte_index(&display, caret_index)))
            .unwrap_or(px(0.0));
        // 水平滚动量在渲染时算好，鼠标命中直接复用（免去重复测量）。
        self.scroll = self.scroll_offset(shaped.as_ref(), caret_x);
        let offset = self.scroll;
        let highlights = self.highlights(&display);
        let placeholder = self.placeholder.clone();

        let mut row = div()
            .flex()
            .items_center()
            .h_full()
            .whitespace_nowrap()
            .ml(-offset);
        if display.is_empty() {
            row = row.child(
                div()
                    .text_size(px(FONT_SIZE))
                    .text_color(theme.tertiary_text())
                    .child(placeholder),
            );
        } else {
            row = row.child(
                div()
                    .text_size(px(FONT_SIZE))
                    .text_color(theme.primary_text())
                    .child(
                        StyledText::new(SharedString::from(display)).with_highlights(highlights),
                    ),
            );
        }

        let metrics = self.metrics.clone();
        let focus = self.focus.clone();
        let entity = cx.entity();
        div()
            // 预绘制阶段拿到文本区位置：注册官方文本输入处理器（IME/剪贴板的入口）。
            .on_children_prepainted(move |bounds, window, cx| {
                let Some(bounds) = bounds.first().copied() else {
                    return;
                };
                metrics.set(InputMetrics {
                    bounds,
                    viewport: bounds.size.width,
                });
                window.handle_input(&focus, ElementInputHandler::new(bounds, entity.clone()), cx);
            })
            .id(self.id.clone())
            .relative()
            .flex()
            .items_center()
            .w_full()
            .h(px(INPUT_HEIGHT))
            .px(px(PADDING_X))
            .rounded(px(sizes::RADIUS_CONTROL))
            .border_1()
            .border_color(if focused {
                theme.accent()
            } else {
                theme.line_strong()
            })
            .bg(if self.disabled {
                theme.chrome()
            } else {
                theme.window()
            })
            .text_size(px(FONT_SIZE))
            .text_color(if self.disabled {
                theme.tertiary_text()
            } else {
                theme.primary_text()
            })
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key_down))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .child(
                div()
                    .relative()
                    .flex()
                    .items_center()
                    .flex_1()
                    .min_w(px(0.0))
                    .h_full()
                    .overflow_hidden()
                    .child(row)
                    .when(focused, |this| {
                        this.child(
                            div()
                                .absolute()
                                .left(caret_x - offset)
                                .top(px((INPUT_HEIGHT - 2.0 * BORDER - CARET_HEIGHT) / 2.0))
                                .w(px(CARET_WIDTH))
                                .h(px(CARET_HEIGHT))
                                .bg(theme.accent()),
                        )
                    }),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn model(text: &str) -> TextModel {
        let mut model = TextModel::default();
        model.set_text(text);
        model
    }

    #[test]
    fn caret_moves_and_inserts_at_cursor() {
        let mut model = model("abc");
        model.move_horizontal(-1, false);
        model.insert("X");
        assert_eq!(model.text(), "abXc");
        assert_eq!(model.cursor(), 3);
    }

    #[test]
    fn selection_replaces_and_copies() {
        let mut model = model("报告📦");
        model.home(false);
        model.move_horizontal(2, true);
        assert_eq!(model.selected_text(), "报告");
        model.insert("Lumen");
        assert_eq!(model.text(), "Lumen📦");
    }

    #[test]
    fn select_all_then_delete_clears() {
        let mut model = model("abcdef");
        model.select_all();
        assert_eq!(model.selected_text(), "abcdef");
        model.delete_backward();
        assert_eq!(model.text(), "");
        assert_eq!(model.cursor(), 0);
    }

    #[test]
    fn home_end_and_shift_selection() {
        let mut model = model("abc");
        model.home(false);
        assert_eq!(model.cursor(), 0);
        model.end(true);
        assert_eq!(model.selection(), 0..3);
        model.end(false);
        assert_eq!(model.cursor(), 3);
    }

    #[test]
    fn delete_word_backward_stops_at_whitespace() {
        let mut model = model("hello world");
        model.delete_word_backward();
        assert_eq!(model.text(), "hello ");
        model.delete_word_backward();
        assert_eq!(model.text(), "");
    }

    #[test]
    fn utf16_mapping_handles_emoji_and_cjk() {
        let model = model("a📦报");
        assert_eq!(model.char_to_utf16(0), 0);
        assert_eq!(model.char_to_utf16(1), 1);
        // emoji 占两个 UTF-16 码元
        assert_eq!(model.char_to_utf16(2), 3);
        assert_eq!(model.char_to_utf16(3), 4);
        assert_eq!(model.utf16_to_char(0), 0);
        assert_eq!(model.utf16_to_char(1), 1);
        assert_eq!(model.utf16_to_char(3), 2);
        assert_eq!(model.utf16_to_char(4), 3);
        assert_eq!(model.text_for_utf16(1..3), "📦");
    }

    #[test]
    fn replace_utf16_clamps_and_reports_inserted_range() {
        let mut model = model("abcd");
        let inserted = model.replace_utf16(Some(1..3), "XY");
        assert_eq!(inserted, 1..3);
        assert_eq!(model.text(), "aXYd");
        assert_eq!(model.cursor(), 3);
    }

    #[test]
    fn insert_flattens_newlines() {
        let mut model = TextModel::default();
        model.insert("a\nb\r\nc");
        assert_eq!(model.text(), "a b  c");
    }

    #[test]
    fn byte_index_handles_multibyte_text() {
        assert_eq!(byte_index("abc", 2), 2);
        assert_eq!(byte_index("报告", 1), 3);
        assert_eq!(byte_index("报告", 9), 6);
        assert_eq!(byte_index("📦x", 1), 4);
    }

    #[test]
    fn marked_range_is_cleared_by_typing() {
        let mut model = TextModel::default();
        model.replace_utf16(None, "ni");
        model.set_marked(Some(0..2));
        assert_eq!(model.marked(), Some(0..2));
        model.insert("h");
        assert_eq!(model.marked(), None);
    }

    #[test]
    fn insert_truncates_at_char_limit() {
        // 粘贴超长内容：直接截断到上限，不反复搬运（LS-B3-03）。
        let mut model = TextModel::default();
        model.insert(&"a".repeat(MAX_INPUT_CHARS + 500));
        assert_eq!(model.char_len(), MAX_INPUT_CHARS);
        assert_eq!(model.cursor(), MAX_INPUT_CHARS);

        // 多字节文本按字符截断，不能切坏 UTF-8。
        let mut model = TextModel::default();
        model.insert(&"报告📦".repeat(MAX_INPUT_CHARS));
        assert_eq!(model.char_len(), MAX_INPUT_CHARS);
        assert_eq!(model.selected_text(), "");
    }

    #[test]
    fn utf16_replace_and_set_text_truncate() {
        let mut model = TextModel::default();
        model.replace_utf16(None, &"字".repeat(MAX_INPUT_CHARS + 10));
        assert_eq!(model.char_len(), MAX_INPUT_CHARS);
        assert_eq!(model.cursor(), MAX_INPUT_CHARS);

        model.set_text("x".repeat(MAX_INPUT_CHARS + 10));
        assert_eq!(model.char_len(), MAX_INPUT_CHARS);
    }

    #[test]
    fn wipe_clears_text_and_selection() {
        let mut model = TextModel::default();
        model.insert("secret123");
        model.select_all();
        model.wipe();
        assert_eq!(model.text(), "");
        assert_eq!(model.cursor(), 0);
        assert!(!model.has_selection(), "选区也要收回 0..0");
    }
}
