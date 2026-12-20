//! 输入组件（`crates/lumen-ui/src/input.rs`）的专项安全用例。
//!
//! 只读审计：不修改被测仓库，直接用 `lumen_ui::input::TextModel` 的公开 API 驱动
//! 真实的编辑模型（不是复制品），验证 UTF-16 ↔ 字符索引换算、选区/标记范围、
//! 畸形参数与超长输入下的 panic 与不变式。

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::time::Instant;

use lumen_ui::input::{byte_index, TextModel};

/// 覆盖 ASCII、CJK、代理对、组合符、Bidi 控制符、控制字符与 ZWJ 的字符池。
const POOL: &[char] = &[
    'a', 'Z', '0', ' ', '-', '.', '/', '\\', ';', 'é', '报', '告', '📦', '🧑', '🏽', '\u{200d}',
    '\u{0301}', '\u{202e}', '\u{2066}', '\u{2069}', '\u{0000}', '\u{0001}', '\u{000a}', '\u{000d}',
    '\u{001b}', '\u{feff}', '\u{10ffff}',
];

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        // splitmix64
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn below(&mut self, n: usize) -> usize {
        if n == 0 {
            0
        } else {
            (self.next() % n as u64) as usize
        }
    }
}

fn random_text(rng: &mut Rng, max_chars: usize) -> String {
    let len = rng.below(max_chars + 1);
    (0..len).map(|_| POOL[rng.below(POOL.len())]).collect()
}

/// 每次操作后都要成立的不变式（违反即视为缺陷）。
fn check_invariants(model: &TextModel, context: &str) {
    let len = model.char_len();
    assert!(
        model.cursor() <= len,
        "光标越过文本末尾：cursor={} char_len={} ({context})",
        model.cursor(),
        len
    );
    let selection = model.selection();
    assert!(
        selection.start <= selection.end,
        "选区反向：{selection:?} ({context})"
    );
    assert!(
        selection.end <= len,
        "选区越过文本末尾：{selection:?} char_len={len} ({context})"
    );
    // selected_text 必须等于按字符切片的真实内容。
    let expected: String = model
        .text()
        .chars()
        .skip(selection.start)
        .take(selection.end - selection.start)
        .collect();
    assert_eq!(
        model.selected_text(),
        expected,
        "selected_text 与选区不一致 ({context})"
    );
    // UTF-16 长度必须与文本一致（代理对按 2 计）。
    let utf16 = model.char_to_utf16(len);
    assert_eq!(
        utf16,
        model.text().encode_utf16().count(),
        "char_to_utf16 与 UTF-16 长度不一致 ({context})"
    );
    if let Some(marked) = model.marked() {
        assert!(
            marked.start <= marked.end && marked.end <= len,
            "marked 范围越界：{marked:?} char_len={len} ({context})"
        );
    }
}

#[test]
fn fuzz_editing_never_panics_and_keeps_invariants() {
    let mut rng = Rng(0x5eed_1234_abcd_0001);
    let mut panics = 0usize;
    let mut ops = 0usize;

    for round in 0..600 {
        let seed_text = random_text(&mut rng, 24);
        let result = catch_unwind(AssertUnwindSafe(|| {
            let mut model = TextModel::default();
            model.set_text(seed_text.clone());
            for step in 0..120 {
                let len = model.char_len();
                let op = rng.below(14);
                let context = format!("round={round} step={step} op={op} text={:?}", model.text());
                match op {
                    0 => {
                        let text = random_text(&mut rng, 3);
                        model.insert(&text);
                    }
                    1 => model.delete_backward(),
                    2 => model.delete_forward(),
                    3 => model.delete_word_backward(),
                    4 => model.delete_word_forward(),
                    5 => model.move_to(rng.below(len + 4), rng.next() % 2 == 0),
                    6 => model.move_horizontal(
                        (rng.below(7) as isize) - 3,
                        rng.next() % 2 == 0,
                    ),
                    7 => model.move_word((rng.below(5) as isize) - 2, rng.next() % 2 == 0),
                    8 => {
                        if rng.next() % 2 == 0 {
                            model.home(rng.next() % 2 == 0)
                        } else {
                            model.end(rng.next() % 2 == 0)
                        }
                    }
                    9 => model.select_all(),
                    10 => {
                        // 平台可能给出任意 UTF-16 范围（含反向、越界、拆代理对）。
                        let a = rng.below(len * 2 + 6);
                        let b = rng.below(len * 2 + 6);
                        let range = if rng.next() % 4 == 0 { b..a } else { a..b };
                        let text = random_text(&mut rng, 2);
                        model.replace_utf16(Some(range), &text);
                    }
                    11 => {
                        let text = random_text(&mut rng, 12);
                        model.set_text(text);
                    }
                    12 => {
                        let range = rng.below(len + 2)..rng.below(len + 3);
                        model.set_marked(Some(range));
                        model.set_marked(None);
                    }
                    _ => {
                        let a = rng.below(len + 3);
                        let b = rng.below(len + 3);
                        let _ = model.text_for_utf16(a..b);
                        let _ = model.text_for_utf16(b..a);
                        let _ = model.char_to_utf16(a);
                        let _ = model.char_to_utf16_range(a..b);
                        let _ = model.utf16_to_char(a);
                        let _ = byte_index(model.text(), a);
                    }
                }
                check_invariants(&model, &context);
                ops += 1;
            }
        }));
        if result.is_err() {
            panics += 1;
        }
    }
    println!("input fuzz: {ops} ops, {panics} panics");
    assert_eq!(panics, 0, "输入模型在 {panics} 轮里 panic");
}

#[test]
fn empty_and_tiny_texts_are_safe() {
    let mut model = TextModel::default();
    model.delete_backward();
    model.delete_forward();
    model.delete_word_backward();
    model.delete_word_forward();
    model.move_horizontal(-5, true);
    model.move_word(-3, true);
    model.home(false);
    model.end(true);
    assert_eq!(model.text(), "");
    assert_eq!(model.cursor(), 0);
    assert_eq!(model.replace_utf16(Some(0..0), "ab"), 0..2);
    assert_eq!(model.text(), "ab");
    assert_eq!(model.text_for_utf16(5..9), "");
    assert_eq!(model.text_for_utf16(9..5), "");
}

#[test]
fn utf16_offsets_inside_surrogate_pairs_are_clamped() {
    let mut model = TextModel::default();
    model.set_text("📦b");
    // 落在代理对中间：向外取整到字符边界，绝不切坏 UTF-8。
    assert_eq!(model.utf16_to_char(1), 1);
    assert_eq!(model.utf16_to_char(2), 1);
    assert_eq!(model.text_for_utf16(0..1), "📦");
    assert_eq!(model.text_for_utf16(1..2), "");
    assert_eq!(model.text_for_utf16(2..3), "b");
    // 用 1..2（拆开代理对）替换：结果必须是合法字符串。
    let inserted = model.replace_utf16(Some(1..2), "X");
    assert_eq!(model.text(), "📦Xb");
    assert_eq!(inserted, 1..2);
}

#[test]
fn reversed_and_out_of_range_utf16_ranges_do_not_corrupt() {
    let mut model = TextModel::default();
    model.set_text("报告abc");
    // 反向范围（start > end）：start 被收敛到 `utf16_to_char(start)`，即文本末尾，
    // end 再被 `.max(start)` 抬到同一点 —— 等价于在末尾插入，不会 panic、不会切坏 UTF-8。
    model.replace_utf16(Some(5..2), "Z");
    assert_eq!(model.text(), "报告abcZ");
    // 远超末尾的范围：收敛到末尾。
    model.replace_utf16(Some(999..1000), "!");
    assert_eq!(model.text(), "报告abcZ!");
    assert_eq!(model.cursor(), model.char_len());
}

#[test]
fn bidi_and_control_characters_are_stored_verbatim() {
    // Bidi 控制符不应改变字符索引语义（逻辑顺序即存储顺序）。
    let text = "a\u{202e}b\u{2066}c\u{2069}\u{200d}📦\u{0000}";
    let mut model = TextModel::default();
    model.set_text(text);
    assert_eq!(model.text(), text, "Bidi/控制字符不得被静默改写");
    assert_eq!(model.char_len(), text.chars().count());
    model.home(false);
    model.move_horizontal(2, true);
    assert_eq!(model.selection(), 0..2);
    // 第 1 个字符是 RLO（1 个 UTF-16 码元）；emoji 在字符 7、UTF-16 偏移 7（占 2 个码元）。
    assert_eq!(model.char_to_utf16(1), 1);
    assert_eq!(model.char_to_utf16(6), 6);
    assert_eq!(model.char_to_utf16(7), 7);
    assert_eq!(model.char_to_utf16(8), 9, "emoji 占两个 UTF-16 码元");
}

#[test]
fn marked_range_is_cleared_by_replace_but_not_by_delete() {
    // 发现（LS-16）：`insert` / `replace_utf16` / `move_to` 会清 marked，
    // 但 `delete_backward` / `delete_forward` / `delete_word_*` **不清**。
    // 这里固定当前行为，并确认「陈旧 marked」不会造成越界 panic 或切坏文本。
    let mut model = TextModel::default();
    model.replace_utf16(None, "nihao");
    model.set_marked(Some(0..5));
    assert_eq!(model.marked(), Some(0..5));
    model.replace_utf16(Some(0..5), "你好");
    assert_eq!(model.marked(), None, "提交/替换后必须清除组字范围");

    model.set_marked(Some(0..2));
    model.delete_backward();
    assert_eq!(model.text(), "你");
    // 当前实现：删除路径未清 marked，仍停留在旧范围（已报告，非阻塞）。
    assert_eq!(model.marked(), Some(0..2));
    // 但对外上报的 UTF-16 范围必须收敛在文本内，不能把越界范围交给平台。
    let reported = model.char_to_utf16_range(model.marked().expect("marked"));
    assert_eq!(reported, 0..1, "marked 必须夹到文本长度内");
    assert_eq!(model.text_for_utf16(reported), "你");

    model.set_marked(Some(0..1));
    model.move_to(0, false);
    model.set_marked(Some(0..1));
    model.delete_forward();
    assert_eq!(model.text(), "");
    assert_eq!(model.text_for_utf16(0..9), "");
}

/// 在固定长度文本上做 n 次「末尾插入 + 退格」，返回单次编辑耗时（秒）。
fn edit_cost(chars: usize, rounds: usize) -> f64 {
    let mut model = TextModel::default();
    model.set_text("a".repeat(chars));
    let start = Instant::now();
    for _ in 0..rounds {
        model.insert("x");
        model.delete_backward();
    }
    start.elapsed().as_secs_f64() / rounds as f64
}

#[test]
fn paste_of_one_megabyte_stays_linear_and_bounded() {
    // 单次编辑是 O(n)（`byte_index` 逐字符走一遍）：10 倍文本应约 10 倍耗时。
    // 若出现 O(n²) 或更差，比值会远大于 10 —— 这里用 30 倍做上限。
    let small = edit_cost(60_000, 200);
    let large = edit_cost(600_000, 200);
    let ratio = large / small.max(1e-9);
    println!(
        "单次编辑耗时：6 万字符 {:.2} ms，60 万字符 {:.2} ms，比值 {:.1}x（debug 构建）",
        small * 1e3,
        large * 1e3,
        ratio
    );
    assert!(
        ratio < 30.0,
        "文本扩大 10 倍后单次编辑耗时涨了 {ratio:.1} 倍，疑似超线性"
    );
    // 1 MB 级文本上的绝对耗时（调试构建）：用于评估「粘贴超长内容」的 UI 卡顿，
    // 该数值本身作为报告证据，不作为失败条件。
    let huge = edit_cost(560_000, 20);
    println!("60 万字符单次按键：{:.2} ms", huge * 1e3);
}

#[test]
fn selected_text_never_leaks_beyond_selection() {
    let mut model = TextModel::default();
    model.set_text("机密密码📦tail");
    model.home(false);
    model.move_horizontal(4, true);
    assert_eq!(model.selected_text(), "机密密码");
    model.move_horizontal(-2, true);
    assert_eq!(model.selected_text(), "机密");
}
