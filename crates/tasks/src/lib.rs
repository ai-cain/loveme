#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TaskStatus {
    Pending,
    Completed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Task {
    pub id: String,
    pub title: String,
    pub notes: Option<String>,
    pub status: TaskStatus,
}

impl Task {
    pub fn new(id: &str, title: &str, notes: Option<&str>) -> Result<Self, TaskError> {
        if id.trim().is_empty() || id.len() > 256 {
            return Err(TaskError::InvalidId);
        }
        if title.trim().is_empty() || title.len() > 1024 {
            return Err(TaskError::InvalidTitle);
        }
        if notes.is_some_and(|notes| notes.len() > 16384) {
            return Err(TaskError::InvalidNotes);
        }
        Ok(Self {
            id: id.to_owned(),
            title: title.to_owned(),
            notes: notes.map(str::to_owned),
            status: TaskStatus::Pending,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TaskError {
    InvalidId,
    InvalidTitle,
    InvalidNotes,
    DuplicateId,
    NotFound,
}

/// An in-memory task collection for domain operations and tests.
#[derive(Default)]
pub struct TaskList {
    tasks: Vec<Task>,
}

impl TaskList {
    pub fn create(&mut self, id: &str, title: &str, notes: Option<&str>) -> Result<(), TaskError> {
        let task = Task::new(id, title, notes)?;
        if self.tasks.iter().any(|task| task.id == id) {
            return Err(TaskError::DuplicateId);
        }
        self.tasks.push(task);
        Ok(())
    }

    pub fn list(&self, status: Option<TaskStatus>, limit: usize) -> Vec<&Task> {
        self.tasks
            .iter()
            .filter(|task| status.is_none() || status == Some(task.status))
            .take(limit)
            .collect()
    }

    pub fn complete(&mut self, id: &str) -> Result<(), TaskError> {
        let task = self
            .tasks
            .iter_mut()
            .find(|task| task.id == id)
            .ok_or(TaskError::NotFound)?;
        task.status = TaskStatus::Completed;
        Ok(())
    }
}
