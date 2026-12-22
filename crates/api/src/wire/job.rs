use crate::Id;

open_enum! {
    pub enum JobType {
        CopyFolder = "CopyFolder",
        BatchOperation = "BatchOperation",
        FolderBlueprintLaunch = "FolderBlueprintLaunch",
        TaskBlueprintLaunch = "TaskBlueprintLaunch",
        SubmitRequestForm = "SubmitRequestForm",
    }
}

open_enum! {
    pub enum JobStatus {
        InQueue = "InQueue",
        InProgress = "InProgress",
        Completed = "Completed",
        Failed = "Failed",
    }
}

record! {
    /// Work that Wrike does in the background.
    pub struct AsyncJob {
        id: Id,
    } optional {
        #[serde(rename = "type")]
        kind: JobType,
        status: JobStatus,
        progress_percent: f64,
        #[serde(deserialize_with = "super::number::whole")]
        total_count: i64,
        #[serde(deserialize_with = "super::number::whole")]
        processed_count: i64,
        error_message: String,
        result: JobResult,
    }
}

record! {
    /// What a finished job made. Which part is present depends on the job's type.
    pub struct JobResult {
    } optional {
        folder_id: Id,
        operations: Vec<OperationResult>,
    }
}

record! {
    /// The outcome of one entry of a batch. The texts in `status` and `error_code` are not
    /// documented.
    pub struct OperationResult {
    } optional {
        client_id: String,
        #[serde(rename = "type")]
        kind: String,
        status: String,
        value: CreatedItem,
        error_code: String,
        error_message: String,
    }
}

record! {
    pub struct CreatedItem {
        id: Id,
    } optional {
    }
}
