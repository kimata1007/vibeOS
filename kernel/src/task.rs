//! Fixed-capacity task state table for the early single-core scheduler.

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TaskId(usize);

impl TaskId {
    pub const fn index(self) -> usize {
        self.0
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TaskState {
    Empty,
    Ready,
    Running,
    Blocked,
    Exited,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TaskError {
    Capacity,
    InvalidTask,
    InvalidState,
    NoRunningTask,
    NoRunnableTask,
}

/// A small round-robin ready queue represented by a fixed array of task states.
pub struct TaskTable<const N: usize> {
    states: [TaskState; N],
    current: Option<TaskId>,
    next_hint: usize,
}

impl<const N: usize> TaskTable<N> {
    pub const fn new() -> Self {
        Self {
            states: [TaskState::Empty; N],
            current: None,
            next_hint: 0,
        }
    }

    pub fn reset(&mut self) {
        self.states.fill(TaskState::Empty);
        self.current = None;
        self.next_hint = 0;
    }

    pub fn create(&mut self) -> Result<TaskId, TaskError> {
        let index = self
            .states
            .iter()
            .position(|state| *state == TaskState::Empty)
            .ok_or(TaskError::Capacity)?;
        self.states[index] = TaskState::Ready;
        Ok(TaskId(index))
    }

    pub fn dispatch_next(&mut self) -> Result<TaskId, TaskError> {
        if self.current.is_some() {
            return Err(TaskError::InvalidState);
        }
        if N == 0 {
            return Err(TaskError::NoRunnableTask);
        }
        for offset in 0..N {
            let index = (self.next_hint + offset) % N;
            if self.states[index] == TaskState::Ready {
                self.states[index] = TaskState::Running;
                self.current = Some(TaskId(index));
                self.next_hint = (index + 1) % N;
                return Ok(TaskId(index));
            }
        }
        Err(TaskError::NoRunnableTask)
    }

    pub fn current(&self) -> Option<TaskId> {
        self.current
    }

    pub fn state(&self, task: TaskId) -> Result<TaskState, TaskError> {
        self.state_from_index(task.0)
    }

    pub fn state_from_index(&self, index: usize) -> Result<TaskState, TaskError> {
        self.states
            .get(index)
            .copied()
            .filter(|state| *state != TaskState::Empty)
            .ok_or(TaskError::InvalidTask)
    }

    pub fn yield_current(&mut self) -> Result<TaskId, TaskError> {
        let current = self.current.ok_or(TaskError::NoRunningTask)?;
        self.states[current.0] = TaskState::Ready;
        self.current = None;
        self.dispatch_next()
    }

    pub fn preempt_current(&mut self) -> Result<TaskId, TaskError> {
        let current = self.current.ok_or(TaskError::NoRunningTask)?;
        self.states[current.0] = TaskState::Ready;
        self.current = None;
        self.dispatch_next()
    }

    pub fn block_current(&mut self) -> Result<TaskId, TaskError> {
        let current = self.current.ok_or(TaskError::NoRunningTask)?;
        self.states[current.0] = TaskState::Blocked;
        self.current = None;
        self.dispatch_next()
    }

    pub fn wake(&mut self, task: TaskId) -> Result<(), TaskError> {
        let state = self.states.get_mut(task.0).ok_or(TaskError::InvalidTask)?;
        if *state != TaskState::Blocked {
            return Err(TaskError::InvalidState);
        }
        *state = TaskState::Ready;
        Ok(())
    }

    pub fn exit_current(&mut self) -> Result<(), TaskError> {
        let current = self.current.ok_or(TaskError::NoRunningTask)?;
        self.states[current.0] = TaskState::Exited;
        self.current = None;
        Ok(())
    }
}

impl<const N: usize> Default for TaskTable<N> {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::{TaskError, TaskState, TaskTable};

    #[test]
    fn dispatches_ready_tasks_in_round_robin_order() {
        let mut tasks = TaskTable::<3>::new();
        let first = tasks.create().unwrap();
        let second = tasks.create().unwrap();
        assert_eq!(tasks.dispatch_next(), Ok(first));
        assert_eq!(tasks.yield_current(), Ok(second));
        assert_eq!(tasks.current(), Some(second));
        assert_eq!(tasks.state(first), Ok(TaskState::Ready));
        assert_eq!(tasks.state(second), Ok(TaskState::Running));
    }

    #[test]
    fn preempts_running_task_and_selects_the_next_ready_task() {
        let mut tasks = TaskTable::<2>::new();
        let first = tasks.create().unwrap();
        let second = tasks.create().unwrap();
        assert_eq!(tasks.dispatch_next(), Ok(first));
        assert_eq!(tasks.preempt_current(), Ok(second));
        assert_eq!(tasks.state(first), Ok(TaskState::Ready));
        assert_eq!(tasks.state(second), Ok(TaskState::Running));
        assert_eq!(tasks.preempt_current(), Ok(first));
    }

    #[test]
    fn blocks_wakes_and_exits_tasks() {
        let mut tasks = TaskTable::<2>::new();
        let first = tasks.create().unwrap();
        let second = tasks.create().unwrap();
        assert_eq!(tasks.dispatch_next(), Ok(first));
        assert_eq!(tasks.block_current(), Ok(second));
        assert_eq!(tasks.state(first), Ok(TaskState::Blocked));
        assert_eq!(tasks.wake(first), Ok(()));
        assert_eq!(tasks.exit_current(), Ok(()));
        assert_eq!(tasks.state(second), Ok(TaskState::Exited));
    }

    #[test]
    fn rejects_capacity_invalid_transitions_and_empty_dispatch() {
        let mut tasks = TaskTable::<1>::new();
        let first = tasks.create().unwrap();
        assert_eq!(tasks.create(), Err(TaskError::Capacity));
        assert_eq!(tasks.dispatch_next(), Ok(first));
        assert_eq!(tasks.dispatch_next(), Err(TaskError::InvalidState));
        assert_eq!(tasks.wake(first), Err(TaskError::InvalidState));
        assert_eq!(tasks.exit_current(), Ok(()));
        assert_eq!(tasks.current(), None);
        assert_eq!(tasks.state(first), Ok(TaskState::Exited));
        assert_eq!(tasks.dispatch_next(), Err(TaskError::NoRunnableTask));
        assert_eq!(tasks.state(super::TaskId(4)), Err(TaskError::InvalidTask));
    }
}
