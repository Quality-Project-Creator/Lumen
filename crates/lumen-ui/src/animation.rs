//! 界面动效曲线（报告 §5.7）。
//!
//! 只定义曲线本身，具体动画挂在各个浮层元素上（弹窗、Toast、任务面板、预览），
//! 因此动画只重绘对应子树，不会整窗重绘。GPUI 会自动遵循系统「减少动效」设置。

use std::time::Duration;

use gpui::Animation;

/// 弹层/Toast 的进入动画：180ms，ease-out-back（末端轻微过冲）。
pub fn pop() -> Animation {
    Animation::new(Duration::from_millis(180)).with_easing(ease_out_back)
}

/// 面板/列表的温和过渡：220ms，ease-out-cubic，不过冲。
pub fn settle() -> Animation {
    Animation::new(Duration::from_millis(220)).with_easing(|time| 1.0 - (1.0 - time).powi(3))
}

/// 标准 ease-out-back：末端约 10% 过冲后回落。
fn ease_out_back(time: f32) -> f32 {
    const C1: f32 = 1.70158;
    const C3: f32 = C1 + 1.0;
    let shifted = time - 1.0;
    1.0 + C3 * shifted.powi(3) + C1 * shifted.powi(2)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ease_out_back_starts_at_zero_and_overshoots() {
        assert!((ease_out_back(0.0) - 0.0).abs() < 0.001);
        assert!((ease_out_back(1.0) - 1.0).abs() < 0.001);
        // 中后段应超过 1，形成轻微回弹。
        assert!(ease_out_back(0.8) > 1.0);
    }

    #[test]
    fn animations_fit_the_spec_duration() {
        assert!(pop().duration >= Duration::from_millis(150));
        assert!(pop().duration <= Duration::from_millis(300));
        assert!(settle().duration <= Duration::from_millis(300));
    }
}
