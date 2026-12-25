//! Command errors with MongoDB's codes.
#[derive(Debug, Clone)]
pub struct Err {
    pub code: i32,
    pub msg: String,
    /// Extra fields for the reply: a duplicate key's keyPattern and keyValue.
    pub extra: Vec<u8>,
}
pub type Res<T> = Result<T, Err>;
pub fn err<T>(code: i32, msg: impl Into<String>) -> Res<T> {
    Err(Err { code, msg: msg.into(), extra: vec![] })
}
pub fn bad<T>(msg: impl Into<String>) -> Res<T> {
    err(BAD_VALUE, msg)
}
pub const BAD_VALUE: i32 = 2;
pub const PARSE: i32 = 9;
pub const UNAUTHORIZED: i32 = 13;
pub const TYPE: i32 = 14;
pub const NS_NOT_FOUND: i32 = 26;
pub const CURSOR_NOT_FOUND: i32 = 43;
pub const TIMEOUT: i32 = 50;
pub const DUP: i32 = 11000;
pub const REGEX_LIMIT: i32 = 51156;
/// Not an answer: the work is too big for a network thread and starts again on a pool thread.
pub const OFFLOAD: i32 = -1;
/// Not an answer either: the command waits for news and is then run again.
pub const LATER: i32 = -4;
/// Only the primary of a replica set takes writes.
pub const NOT_PRIMARY: i32 = 10107;
/// The operation was stopped by killOp.
pub const INTERRUPTED: i32 = 11601;

pub fn code_name(code: i32) -> &'static str {
    match code {
        1 => "InternalError",
        2 => "BadValue",
        9 => "FailedToParse",
        11 => "UserNotFound",
        13 => "Unauthorized",
        14 => "TypeMismatch",
        15 => "Overflow",
        18 => "AuthenticationFailed",
        22 => "InvalidBSON",
        20 => "IllegalOperation",
        322 => "APIVersionError",
        323 => "APIStrictError",
        26 => "NamespaceNotFound",
        27 => "IndexNotFound",
        31 => "RoleNotFound",
        40 => "ConflictingUpdateOperators",
        43 => "CursorNotFound",
        48 => "NamespaceExists",
        50 => "MaxTimeMSExpired",
        52 => "DollarPrefixedFieldName",
        59 => "CommandNotFound",
        66 => "ImmutableField",
        67 => "CannotCreateIndex",
        72 => "InvalidOptions",
        73 => "InvalidNamespace",
        76 => "NoReplicationEnabled",
        85 => "IndexOptionsConflict",
        86 => "IndexKeySpecsConflict",
        24 => "LockTimeout",
        74 => "NodeNotFound",
        4 => "NoSuchKey",
        16 => "InvalidLength",
        64 => "WriteConcernTimeout",
        79 => "UnknownReplWriteConcern",
        205 => "ClusterTimeFailsRateLimiter",
        207 => "InvalidUUID",
        40414 => "IDLFailedToParse",
        40415 => "IDLUnknownField",
        50768 => "NotARetryableWriteCommand",
        91 => "ShutdownInProgress",
        93 => "InvalidReplicaSetConfig",
        94 => "NotYetInitialized",
        95 => "NotSecondary",
        98 => "DBPathInUse",
        100 => "UnsatisfiableWriteConcern",
        103 => "NewReplicaSetConfigurationIncompatible",
        109 => "ConfigurationInProgress",
        112 => "WriteConflict",
        115 => "CommandNotSupported",
        117 => "ConflictingOperationInProgress",
        123 => "NotAReplicaSet",
        125 => "CommandFailed",
        189 => "PrimarySteppedDown",
        217 => "IncompleteTransactionHistory",
        225 => "TransactionTooOld",
        239 => "SnapshotTooOld",
        246 => "SnapshotUnavailable",
        251 => "NoSuchTransaction",
        256 => "TransactionCommitted",
        262 => "ExceededTimeLimit",
        280 => "ChangeStreamFatalError",
        286 => "ChangeStreamHistoryLost",
        11602 => "InterruptedDueToReplStateChange",
        13435 => "NotPrimaryNoSecondaryOk",
        13436 => "NotPrimaryOrSecondary",
        140 => "InvalidSSLConfiguration",
        146 => "ExceededMemoryLimit",
        168 => "InvalidPipelineOperator",
        171 => "CannotIndexParallelArrays",
        197 => "InvalidIndexSpecificationOption",
        241 => "ConversionFailure",
        263 => "OperationNotSupportedInTransaction",
        292 => "QueryExceededMemoryLimitNoDiskUseAllowed",
        11000 => "DuplicateKey",
        11601 => "Interrupted",
        10107 => "NotWritablePrimary",
        10334 => "BSONObjectTooLarge",
        14031 => "OutOfDiskSpace",
        51003 => "Location51003",
        _ => "",
    }
}
impl From<std::io::Error> for Err {
    fn from(e: std::io::Error) -> Err {
        let code = if e.raw_os_error() == Some(libc::ENOSPC) { 14031 } else { 1 };
        Err { code, msg: format!("storage error: {e}"), extra: vec![] }
    }
}
