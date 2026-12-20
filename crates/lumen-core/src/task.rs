//! 任务与进度（规格 6.9 / 7.7）。
//!
//! 纯状态机：不持有线程、不持有 IO 句柄。执行层在每个条目边界调用
//! `update_progress`，并在结束/取消时调用 `complete`/`fail`/`cancel`。
//!
//! 约束：同时最多 3 个运行中任务，其余排队；单个任务失败不影响其他任务。

use serde::{Deserialize, Serialize};

/// 任务标识，单调递增，仅在进程内有效。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct TaskId(pub u64);

/// 任务类型，决定标题动词。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TaskKind {
    Extract,
    Create,
    /// 手动校验（v0.2.0）：只读遍历，不写盘。
    Verify,
    PrepareDrag,
}

impl TaskKind {
    pub const fn verb_zh(self) -> &'static str {
        match self {
            Self::Extract => "正在解压",
            Self::Create => "正在创建",
            Self::Verify => "正在校验",
            Self::PrepareDrag => "正在准备拖放内容",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum TaskState {
    Queued,
    Running,
    Done,
    Failed(String),
    Cancelled,
}

impl TaskState {
    pub fn is_terminal(&self) -> bool {
        matches!(self, Self::Done | Self::Failed(_) | Self::Cancelled)
    }

    pub fn is_active(&self) -> bool {
        matches!(self, Self::Queued | Self::Running)
    }
}

/// 一次进度采样。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TaskProgress {
    pub processed_items: u64,
    pub total_items: Option<u64>,
    pub processed_bytes: u64,
    pub total_bytes: Option<u64>,
    /// 当前处理的条目（包内相对路径）。
    pub current_item: Option<String>,
    pub bytes_per_second: Option<f64>,
}

impl TaskProgress {
    /// 已处理比例：优先按字节，其次按条目数。
    pub fn fraction(&self) -> Option<f32> {
        if let Some(total) = self.total_bytes.filter(|total| *total > 0) {
            return Some((self.processed_bytes as f32 / total as f32).clamp(0.0, 1.0));
        }
        match self.total_items {
            Some(total) if total > 0 => {
                Some((self.processed_items as f32 / total as f32).clamp(0.0, 1.0))
            }
            _ => None,
        }
    }
}

/// 任务记录：UI 直接渲染它。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TaskRecord {
    pub id: TaskId,
    pub kind: TaskKind,
    pub title: String,
    pub subtitle: Option<String>,
    pub state: TaskState,
    pub progress: TaskProgress,
}

impl TaskRecord {
    pub fn is_active(&self) -> bool {
        self.state.is_active()
    }
}

/// 任务队列（最多 3 并行）。
#[derive(Debug, Clone)]
pub struct TaskQueue {
    max_parallel: usize,
    next_id: u64,
    tasks: Vec<TaskRecord>,
}

impl Default for TaskQueue {
    fn default() -> Self {
        Self::new()
    }
}

impl TaskQueue {
    pub const DEFAULT_MAX_PARALLEL: usize = 3;

    pub fn new() -> Self {
        Self::with_max_parallel(Self::DEFAULT_MAX_PARALLEL)
    }

    pub fn with_max_parallel(max_parallel: usize) -> Self {
        Self {
            max_parallel: max_parallel.max(1),
            next_id: 1,
            tasks: Vec::new(),
        }
    }

    /// 提交任务；有空位立即 Running，否则排队。
    pub fn submit(&mut self, kind: TaskKind, title: impl Into<String>) -> TaskId {
        let id = TaskId(self.next_id);
        self.next_id += 1;
        let state = if self.running_count() < self.max_parallel {
            TaskState::Running
        } else {
            TaskState::Queued
        };
        self.tasks.push(TaskRecord {
            id,
            kind,
            title: title.into(),
            subtitle: None,
            state,
            progress: TaskProgress::default(),
        });
        id
    }

    /// 有空位时把最早排队的任务提升为 Running，返回本次启动的任务。
    pub fn start_queued(&mut self) -> Vec<TaskId> {
        let mut started = Vec::new();
        while self.running_count() < self.max_parallel {
            let Some(next) = self
                .tasks
                .iter_mut()
                .find(|task| matches!(task.state, TaskState::Queued))
            else {
                break;
            };
            next.state = TaskState::Running;
            started.push(next.id);
        }
        started
    }

    pub fn get(&self, id: TaskId) -> Option<&TaskRecord> {
        self.tasks.iter().find(|task| task.id == id)
    }

    pub fn get_mut(&mut self, id: TaskId) -> Option<&mut TaskRecord> {
        self.tasks.iter_mut().find(|task| task.id == id)
    }

    pub fn update_progress(&mut self, id: TaskId, progress: TaskProgress) {
        if let Some(task) = self.get_mut(id) {
            if matches!(task.state, TaskState::Running) {
                task.progress = progress;
            }
        }
    }

    pub fn complete(&mut self, id: TaskId) {
        if let Some(task) = self.get_mut(id) {
            task.state = TaskState::Done;
        }
        self.start_queued();
    }

    pub fn fail(&mut self, id: TaskId, message: impl Into<String>) {
        if let Some(task) = self.get_mut(id) {
            task.state = TaskState::Failed(message.into());
        }
        self.start_queued();
    }

    /// 用户取消：排队中的任务直接结束，运行中的等待执行层收尾后再置为 Cancelled。
    pub fn cancel(&mut self, id: TaskId) {
        if let Some(task) = self.get_mut(id) {
            task.state = TaskState::Cancelled;
        }
        self.start_queued();
    }

    pub fn running_count(&self) -> usize {
        self.tasks
            .iter()
            .filter(|task| matches!(task.state, TaskState::Running))
            .count()
    }

    pub fn queued_count(&self) -> usize {
        self.tasks
            .iter()
            .filter(|task| matches!(task.state, TaskState::Queued))
            .count()
    }

    pub fn active_count(&self) -> usize {
        self.tasks.iter().filter(|task| task.is_active()).count()
    }

    pub fn has_active(&self) -> bool {
        self.active_count() > 0
    }

    pub fn records(&self) -> &[TaskRecord] {
        &self.tasks
    }

    /// 全部运行中任务的加权总进度（字节优先）。
    pub fn overall_fraction(&self) -> Option<f32> {
        let running: Vec<&TaskRecord> = self
            .tasks
            .iter()
            .filter(|task| matches!(task.state, TaskState::Running))
            .collect();
        if running.is_empty() {
            return None;
        }
        let mut sum = 0.0f32;
        let mut counted = 0usize;
        for task in running {
            if let Some(fraction) = task.progress.fraction() {
                sum += fraction;
                counted += 1;
            }
        }
        if counted == 0 {
            None
        } else {
            Some(sum / counted as f32)
        }
    }

    /// 清理已结束的任务（任务中心「清除已完成」）。
    pub fn remove_finished(&mut self) {
        self.tasks.retain(|task| task.is_active());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fourth_task_is_queued() {
        let mut queue = TaskQueue::new();
        for _ in 0..3 {
            queue.submit(TaskKind::Extract, "a.zip");
        }
        let fourth = queue.submit(TaskKind::Extract, "b.zip");
        assert_eq!(queue.running_count(), 3);
        assert_eq!(queue.queued_count(), 1);
        assert_eq!(queue.get(fourth).unwrap().state, TaskState::Queued);
    }

    #[test]
    fn completing_a_task_starts_the_next_queued_one() {
        let mut queue = TaskQueue::new();
        let ids: Vec<TaskId> = (0..4)
            .map(|i| queue.submit(TaskKind::Extract, format!("{i}.zip")))
            .collect();
        queue.complete(ids[0]);
        assert_eq!(queue.get(ids[3]).unwrap().state, TaskState::Running);
        assert_eq!(queue.queued_count(), 0);
    }

    #[test]
    fn progress_prefers_bytes_over_items() {
        let progress = TaskProgress {
            processed_items: 1,
            total_items: Some(10),
            processed_bytes: 250,
            total_bytes: Some(1000),
            ..Default::default()
        };
        assert_eq!(progress.fraction(), Some(0.25));
    }

    #[test]
    fn progress_without_totals_is_indeterminate() {
        let progress = TaskProgress::default();
        assert_eq!(progress.fraction(), None);
    }

    #[test]
    fn failure_does_not_block_other_tasks() {
        let mut queue = TaskQueue::new();
        let a = queue.submit(TaskKind::Extract, "a.zip");
        let b = queue.submit(TaskKind::Extract, "b.zip");
        queue.fail(a, "密码不正确");
        assert!(queue.get(a).unwrap().state.is_terminal());
        assert_eq!(queue.get(b).unwrap().state, TaskState::Running);
    }

    #[test]
    fn cancelling_active_tasks_clears_has_active() {
        let mut queue = TaskQueue::new();
        let id = queue.submit(TaskKind::Create, "新压缩包.zip");
        queue.cancel(id);
        assert!(!queue.has_active());
    }

    #[test]
    fn overall_fraction_averages_running_tasks() {
        let mut queue = TaskQueue::new();
        let a = queue.submit(TaskKind::Extract, "a");
        let b = queue.submit(TaskKind::Extract, "b");
        queue.update_progress(
            a,
            TaskProgress {
                processed_bytes: 50,
                total_bytes: Some(100),
                ..Default::default()
            },
        );
        queue.update_progress(
            b,
            TaskProgress {
                processed_bytes: 100,
                total_bytes: Some(100),
                ..Default::default()
            },
        );
        let overall = queue.overall_fraction().expect("some");
        assert!((overall - 0.75).abs() < 1e-6);
    }
}
