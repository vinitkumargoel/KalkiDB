//! Command errors with MongoDB's codes.
#[derive(Debug, Clone)]
pub struct Err {
    pub code: i32,
    pub msg: String,
    /// Extra fields for the reply: a duplicate key's keyPattern and keyValue.
    pub extra: Vec<u8>,
}
impl Err {
    /// The text for the log, which others may get to read: without what stands in braces, as the values of a duplicate key do.
    pub fn in_log(&self) -> String {
        let (mut o, mut deep, mut quoted, mut escaped) = (String::new(), 0, false, false);
        for c in self.msg.chars() {
            match c {
                _ if escaped => escaped = false,
                '\\' if quoted => escaped = true,
                '"' if deep > 0 => quoted = !quoted,
                '{' if !quoted => {
                    if deep == 0 {
                        o.push_str("{…}");
                    }
                    deep += 1;
                }
                '}' if !quoted && deep > 0 => deep -= 1,
                _ if deep == 0 => o.push(c),
                _ => {}
            }
        }
        o
    }
    /// Says which command met the error while it ran.
    pub fn during(self, cmd: &str, ns: &str) -> Err {
        self.because(|| match cmd {
            "getMore" => "Executor error during getMore".into(),
            "find" => format!("Executor error during find command: {ns}"),
            _ => format!("Executor error during {cmd} command on namespace: {ns}"),
        })
    }
    /// The same for a command that writes.
    pub fn writing(self, cmd: &str) -> Err {
        if ["error processing query", "error enumerating plans"].iter().any(|s| self.msg.starts_with(s)) {
            return self; // before it ran
        }
        self.because(|| format!("Plan executor error during {cmd}"))
    }
    /// Says what was being read when the error was met.
    pub fn inside(mut self, what: &str) -> Err {
        self.msg = format!("{what} :: caused by :: {}", self.msg);
        self
    }
    /// The same for documents that cannot be put in order, which is known as soon as the cursor is opened.
    pub fn sorting(self, cmd: &str, ns: &str) -> Err {
        if self.msg.starts_with("cannot sort with keys") { self.during(cmd, ns) } else { self }
    }
    fn because(mut self, f: impl Fn() -> String) -> Err {
        // a document that cannot be sent is found only when it is
        let sending = self.msg.starts_with("cannot convert document to BSON");
        if self.code > 0 && !sending && !matches!(self.code, TIMEOUT | INTERRUPTED | QUERY_PLAN_KILLED) {
            self.msg = format!("{} :: caused by :: {}", f(), self.msg);
        }
        self
    }
}
/// The beginning of what somebody has sent, for an error that repeats it: that may be megabytes.
pub fn short(s: &str) -> std::borrow::Cow<'_, str> {
    const MOST: usize = 2000;
    if s.len() <= MOST { s.into() } else { format!("{}...", &s[..s.floor_char_boundary(MOST)]).into() }
}
pub type Res<T> = Result<T, Err>;
pub fn err<T>(code: i32, msg: impl Into<String>) -> Res<T> {
    Err(fault(code, msg))
}
pub fn bad<T>(msg: impl Into<String>) -> Res<T> {
    err(BAD_VALUE, msg)
}
/// An error as a value, for where err() does not fit.
pub fn fault(code: i32, msg: impl Into<String>) -> Err {
    Err { code, msg: msg.into(), extra: vec![] }
}
/// `at` is the whole path, such as "create.capped".
pub fn missing<T>(at: &str) -> Res<T> {
    err(40414, format!("BSON field '{at}' is missing but a required field"))
}
pub fn unknown_field<T>(at: &str) -> Res<T> {
    err(40415, format!("BSON field '{at}' is an unknown field."))
}
/// Does this error end a whole command, and not just one of its statements?
pub fn ends_all(e: &Err) -> bool {
    matches!(e.code, OFFLOAD | TIMEOUT | INTERRUPTED | WRITE_CONFLICT | NOT_PRIMARY | LOCK_TIMEOUT | SNAPSHOT_UNAVAILABLE)
}
/// The codeName of a reply: codes without a name are called by their number.
pub fn code_text(code: i32) -> std::borrow::Cow<'static, str> {
    match code_name(code) {
        "" => format!("Location{code}").into(),
        name => name.into(),
    }
}
pub const BAD_VALUE: i32 = 2;
pub const PARSE: i32 = 9;
pub const UNAUTHORIZED: i32 = 13;
pub const TYPE: i32 = 14;
pub const NS_NOT_FOUND: i32 = 26;
pub const CURSOR_NOT_FOUND: i32 = 43;
pub const CURSOR_KILLED: i32 = 237;
pub const TIMEOUT: i32 = 50;
pub const DUP: i32 = 11000;
/// What the disk gave back is not what was written.
pub const DAMAGED: i32 = 301;
pub const REGEX_LIMIT: i32 = 51156;
/// Not an answer: the work is too big for a network thread and starts again on a pool thread.
pub const OFFLOAD: i32 = -1;
/// Not an answer: the collection is gone or is another one now, and the command looks it up again.
pub const MOVED: i32 = -2;
/// Not an answer: another transaction has the document, and the command waits for its end.
pub const WAIT: i32 = -3;
/// Not an answer either: the command waits for news and is then run again.
pub const LATER: i32 = -4;
/// Only the primary of a replica set takes writes.
pub const NOT_PRIMARY: i32 = 10107;
/// The operation was stopped by killOp.
pub const INTERRUPTED: i32 = 11601;
/// The member can't serve: it is neither primary nor able to be read from.
pub const NOT_READY: i32 = 13436;
/// The primary stepped down while it had the command.
pub const STEPPED_DOWN: i32 = 189;
// The rest have the names that MongoDB gives them (code_name below). Add one here when it is needed.
pub const INTERNAL_ERROR: i32 = 1;
pub const NO_SUCH_KEY: i32 = 4;
pub const GRAPH_CONTAINS_CYCLE: i32 = 5;
pub const HOST_UNREACHABLE: i32 = 6;
pub const HOST_NOT_FOUND: i32 = 7;
pub const UNKNOWN_ERROR: i32 = 8;
pub const USER_NOT_FOUND: i32 = 11;
pub const UNSUPPORTED_FORMAT: i32 = 12;
pub const OVERFLOW: i32 = 15;
pub const INVALID_LENGTH: i32 = 16;
pub const PROTOCOL_ERROR: i32 = 17;
pub const AUTHENTICATION_FAILED: i32 = 18;
pub const ILLEGAL_OPERATION: i32 = 20;
pub const INVALID_BSON: i32 = 22;
pub const ALREADY_INITIALIZED: i32 = 23;
pub const LOCK_TIMEOUT: i32 = 24;
pub const INDEX_NOT_FOUND: i32 = 27;
pub const PATH_NOT_VIABLE: i32 = 28;
pub const NON_EXISTENT_PATH: i32 = 29;
pub const ROLE_NOT_FOUND: i32 = 31;
pub const CANNOT_BACKFILL_ARRAY: i32 = 34;
pub const FILE_STREAM_FAILED: i32 = 39;
pub const CONFLICTING_UPDATE_OPERATORS: i32 = 40;
pub const LOCK_BUSY: i32 = 46;
pub const NO_MATCHING_DOCUMENT: i32 = 47;
pub const NAMESPACE_EXISTS: i32 = 48;
pub const INVALID_ROLE_MODIFICATION: i32 = 49;
pub const DOLLAR_PREFIXED_FIELD_NAME: i32 = 52;
pub const INVALID_ID_FIELD: i32 = 53;
pub const NOT_SINGLE_VALUE_FIELD: i32 = 54;
pub const INVALID_DB_REF: i32 = 55;
pub const EMPTY_FIELD_NAME: i32 = 56;
pub const COMMAND_NOT_FOUND: i32 = 59;
pub const SHARD_KEY_NOT_FOUND: i32 = 61;
pub const WRITE_CONCERN_TIMEOUT: i32 = 64;
pub const MULTIPLE_ERRORS_OCCURRED: i32 = 65;
pub const IMMUTABLE_FIELD: i32 = 66;
pub const CANNOT_CREATE_INDEX: i32 = 67;
pub const INDEX_ALREADY_EXISTS: i32 = 68;
pub const SHARD_NOT_FOUND: i32 = 70;
pub const INVALID_OPTIONS: i32 = 72;
pub const INVALID_NAMESPACE: i32 = 73;
pub const NODE_NOT_FOUND: i32 = 74;
pub const NO_REPLICATION_ENABLED: i32 = 76;
pub const UNKNOWN_REPL_WRITE_CONCERN: i32 = 79;
pub const INDEX_OPTIONS_CONFLICT: i32 = 85;
pub const INDEX_KEY_SPECS_CONFLICT: i32 = 86;
pub const CANNOT_SPLIT: i32 = 87;
pub const NETWORK_TIMEOUT: i32 = 89;
pub const SHUTDOWN_IN_PROGRESS: i32 = 91;
pub const INVALID_REPLICA_SET_CONFIG: i32 = 93;
pub const NOT_YET_INITIALIZED: i32 = 94;
pub const OPERATION_FAILED: i32 = 96;
pub const UNSATISFIABLE_WRITE_CONCERN: i32 = 100;
pub const NEW_REPLICA_SET_CONFIGURATION_INCOMPATIBLE: i32 = 103;
pub const INCONSISTENT_REPLICA_SET_NAMES: i32 = 108;
pub const CONFIGURATION_IN_PROGRESS: i32 = 109;
pub const NOT_EXACT_VALUE_FIELD: i32 = 111;
pub const WRITE_CONFLICT: i32 = 112;
pub const COMMAND_NOT_SUPPORTED: i32 = 115;
pub const DOC_TOO_LARGE_FOR_CAPPED: i32 = 116;
pub const CONFLICTING_OPERATION_IN_PROGRESS: i32 = 117;
pub const NAMESPACE_NOT_SHARDED: i32 = 118;
pub const DOCUMENT_VALIDATION_FAILURE: i32 = 121;
pub const NOT_A_REPLICA_SET: i32 = 123;
pub const COMMAND_FAILED: i32 = 125;
pub const FAILED_TO_SATISFY_READ_PREFERENCE: i32 = 133;
pub const READ_CONCERN_MAJORITY_NOT_AVAILABLE_YET: i32 = 134;
pub const CAPPED_POSITION_LOST: i32 = 136;
pub const JS_INTERPRETER_FAILURE: i32 = 139;
pub const INVALID_SSL_CONFIGURATION: i32 = 140;
pub const EXCEEDED_MEMORY_LIMIT: i32 = 146;
pub const STALE_EPOCH: i32 = 150;
pub const DURATION_OVERFLOW: i32 = 159;
pub const MAX_STALENESS_OUT_OF_RANGE: i32 = 160;
pub const INCOMPATIBLE_COLLATION_VERSION: i32 = 161;
pub const COLLECTION_IS_EMPTY: i32 = 162;
pub const VIEW_DEPTH_LIMIT_EXCEEDED: i32 = 165;
pub const COMMAND_NOT_SUPPORTED_ON_VIEW: i32 = 166;
pub const OPTION_NOT_SUPPORTED_ON_VIEW: i32 = 167;
pub const INVALID_PIPELINE_OPERATOR: i32 = 168;
pub const COMMAND_ON_SHARDED_VIEW_NOT_SUPPORTED_ON_MONGOD: i32 = 169;
pub const CANNOT_INDEX_PARALLEL_ARRAYS: i32 = 171;
pub const QUERY_PLAN_KILLED: i32 = 175;
pub const ZONE_NOT_FOUND: i32 = 177;
pub const RANGE_OVERLAP_CONFLICT: i32 = 178;
pub const AMBIGUOUS_INDEX_KEY_PATTERN: i32 = 181;
pub const CLIENT_METADATA_MISSING_FIELD: i32 = 183;
pub const CLIENT_METADATA_APP_NAME_TOO_LARGE: i32 = 184;
pub const CLIENT_METADATA_DOCUMENT_TOO_LARGE: i32 = 185;
pub const CLIENT_METADATA_CANNOT_BE_MUTATED: i32 = 186;
pub const INVALID_INDEX_SPECIFICATION_OPTION: i32 = 197;
pub const CANNOT_BUILD_INDEX_KEYS: i32 = 201;
pub const CLUSTER_TIME_FAILS_RATE_LIMITER: i32 = 205;
pub const INVALID_UUID: i32 = 207;
pub const STALE_CLUSTER_TIME: i32 = 209;
pub const KEY_NOT_FOUND: i32 = 211;
pub const DATABASE_DROP_PENDING: i32 = 215;
pub const INCOMPLETE_TRANSACTION_HISTORY: i32 = 217;
pub const QUERY_FEATURE_NOT_ALLOWED: i32 = 224;
pub const TRANSACTION_TOO_OLD: i32 = 225;
pub const MAX_SUB_PIPELINE_DEPTH_EXCEEDED: i32 = 232;
pub const RETRY_CHANGE_STREAM: i32 = 234;
pub const NOT_IMPLEMENTED: i32 = 238;
pub const SNAPSHOT_TOO_OLD: i32 = 239;
pub const CONVERSION_FAILURE: i32 = 241;
pub const SNAPSHOT_UNAVAILABLE: i32 = 246;
pub const NO_SUCH_TRANSACTION: i32 = 251;
pub const TRANSACTION_COMMITTED: i32 = 256;
pub const TOO_MANY_LOGICAL_SESSIONS: i32 = 261;
pub const TOO_MANY_FILES_OPEN: i32 = 264;
pub const EXCEEDED_TIME_LIMIT: i32 = 262;
pub const OPERATION_NOT_SUPPORTED_IN_TRANSACTION: i32 = 263;
pub const FAIL_POINT_SET_FAILED: i32 = 266;
pub const PREPARED_TRANSACTION_IN_PROGRESS: i32 = 267;
pub const MIGRATION_CONFLICT: i32 = 272;
pub const CHANGE_STREAM_FATAL_ERROR: i32 = 280;
pub const WOULD_CHANGE_OWNING_SHARD: i32 = 283;
pub const CHANGE_STREAM_HISTORY_LOST: i32 = 286;
pub const NO_QUERY_EXECUTION_PLANS: i32 = 291;
pub const QUERY_EXCEEDED_MEMORY_LIMIT_NO_DISK_USE_ALLOWED: i32 = 292;
pub const CURRENT_CONFIG_NOT_COMMITTED_YET: i32 = 308;
pub const CONNECTION_POOL_EXPIRED: i32 = 317;
pub const API_VERSION_ERROR: i32 = 322;
pub const API_STRICT_ERROR: i32 = 323;
pub const MECHANISM_UNAVAILABLE: i32 = 334;
pub const API_MISMATCH_ERROR: i32 = 347;
pub const INTERNAL_TRANSACTION_NOT_SUPPORTED: i32 = 358;
pub const CANNOT_CONVERT_INDEX_TO_UNIQUE: i32 = 359;
pub const COLLECTION_UUID_MISMATCH: i32 = 361;
pub const CANNOT_DROP_SHARD_KEY_INDEX: i32 = 370;
pub const USER_WRITES_BLOCKED: i32 = 371;
pub const CONNECTION_ERROR: i32 = 384;
pub const RESOURCE_EXHAUSTED: i32 = 402;
pub const MIGRATION_BLOCKING_OPERATION_COORDINATOR_CLEANING_UP: i32 = 406;
pub const POOLED_CONNECTION_ACQUISITION_EXCEEDED_TIME_LIMIT: i32 = 407;
pub const QUERY_REJECTED_BY_SETTINGS: i32 = 411;
pub const UPDATES_STILL_PENDING: i32 = 412;
pub const ADMISSION_QUEUE_OVERFLOW: i32 = 433;
pub const RATE_LIMIT_EXCEEDED: i32 = 449;
pub const POOLED_CONNECTION_ACQUISITION_REJECTED: i32 = 450;
pub const INTERRUPTED_DUE_TO_RESHARDING_CRITICAL_SECTION: i32 = 453;
pub const INGRESS_REQUEST_RATE_LIMIT_EXCEEDED: i32 = 462;
pub const SHARD_REMOVED_ERROR: i32 = 464;
pub const INTERRUPTED_DUE_TO_ADD_SHARD: i32 = 471;
pub const INTERRUPTED_DUE_TO_OVERLOAD: i32 = 473;
pub const INTERRUPTED_DUE_TO_TIMESERIES_UPGRADE_DOWNGRADE: i32 = 485;
pub const PRIMARY_ONLY_SERVICE_INITIALIZING: i32 = 488;
pub const SEARCH_REQUEST_REJECTED_DUE_TO_OVERLOAD: i32 = 489;
pub const NODE_IN_STEP_DOWN_PERIOD: i32 = 506;
pub const GEO_KEY_EXTRACTION_FAILED: i32 = 510;
pub const QUERY_MEMORY_LIMIT_EXCEEDED: i32 = 521;
pub const SEARCH_REQUEST_CANCELED_DUE_TO_OVERLOAD: i32 = 530;
pub const SOCKET_EXCEPTION: i32 = 9001;
pub const BSON_OBJECT_TOO_LARGE: i32 = 10334;
pub const INTERRUPTED_AT_SHUTDOWN: i32 = 11600;
pub const INTERRUPTED_DUE_TO_REPL_STATE_CHANGE: i32 = 11602;
pub const BACKGROUND_OPERATION_IN_PROGRESS_FOR_DATABASE: i32 = 12586;
pub const BACKGROUND_OPERATION_IN_PROGRESS_FOR_NAMESPACE: i32 = 12587;
pub const MERGE_STAGE_NO_MATCHING_DOCUMENT: i32 = 13113;
pub const DATABASE_DIFFER_CASE: i32 = 13297;
pub const STALE_CONFIG: i32 = 13388;
pub const NOT_PRIMARY_NO_SECONDARY_OK: i32 = 13435;
pub const ID_MISMATCH: i32 = 13596;
pub const OUT_OF_DISK_SPACE: i32 = 14031;
pub const NAMESPACE_CANNOT_BE_SHARDED: i32 = 28769;
pub const IDL_DUPLICATE_FIELD: i32 = 40413;
pub const IDL_FAILED_TO_PARSE: i32 = 40414;
pub const IDL_UNKNOWN_FIELD: i32 = 40415;
pub const NOT_A_RETRYABLE_WRITE_COMMAND: i32 = 50768;
pub const BACKUP_CURSOR_OPEN_CONFLICT_WITH_CHECKPOINT: i32 = 50915;
pub const RETRIABLE_REMOTE_COMMAND_FAILURE: i32 = 91331;
pub const IDL_UNKNOWN_FIELD_POSSIBLE_MONGOCRYPTD: i32 = 4662500;
pub const INTERRUPTED_DUE_TO_FCV_CHANGE: i32 = 10045600;
pub const LOG_WRITE_FAILED: i32 = 42;


pub fn code_name(code: i32) -> &'static str {
    match code {
        0 => "OK",
        1 => "InternalError",
        2 => "BadValue",
        4 => "NoSuchKey",
        5 => "GraphContainsCycle",
        6 => "HostUnreachable",
        7 => "HostNotFound",
        8 => "UnknownError",
        9 => "FailedToParse",
        10 => "CannotMutateObject",
        11 => "UserNotFound",
        12 => "UnsupportedFormat",
        13 => "Unauthorized",
        14 => "TypeMismatch",
        15 => "Overflow",
        16 => "InvalidLength",
        17 => "ProtocolError",
        18 => "AuthenticationFailed",
        19 => "CannotReuseObject",
        20 => "IllegalOperation",
        21 => "EmptyArrayOperation",
        22 => "InvalidBSON",
        23 => "AlreadyInitialized",
        24 => "LockTimeout",
        25 => "RemoteValidationError",
        26 => "NamespaceNotFound",
        27 => "IndexNotFound",
        28 => "PathNotViable",
        29 => "NonExistentPath",
        30 => "InvalidPath",
        31 => "RoleNotFound",
        32 => "RolesNotRelated",
        33 => "PrivilegeNotFound",
        34 => "CannotBackfillArray",
        35 => "UserModificationFailed",
        36 => "RemoteChangeDetected",
        37 => "FileRenameFailed",
        38 => "FileNotOpen",
        39 => "FileStreamFailed",
        40 => "ConflictingUpdateOperators",
        41 => "FileAlreadyOpen",
        42 => "LogWriteFailed",
        43 => "CursorNotFound",
        45 => "UserDataInconsistent",
        46 => "LockBusy",
        47 => "NoMatchingDocument",
        48 => "NamespaceExists",
        49 => "InvalidRoleModification",
        50 => "MaxTimeMSExpired",
        51 => "ManualInterventionRequired",
        52 => "DollarPrefixedFieldName",
        53 => "InvalidIdField",
        54 => "NotSingleValueField",
        55 => "InvalidDBRef",
        56 => "EmptyFieldName",
        57 => "DottedFieldName",
        58 => "RoleModificationFailed",
        59 => "CommandNotFound",
        61 => "ShardKeyNotFound",
        62 => "OplogOperationUnsupported",
        64 => "WriteConcernTimeout",
        65 => "MultipleErrorsOccurred",
        66 => "ImmutableField",
        67 => "CannotCreateIndex",
        68 => "IndexAlreadyExists",
        69 => "AuthSchemaIncompatible",
        70 => "ShardNotFound",
        71 => "ReplicaSetNotFound",
        72 => "InvalidOptions",
        73 => "InvalidNamespace",
        74 => "NodeNotFound",
        75 => "WriteConcernLegacyOK",
        76 => "NoReplicationEnabled",
        77 => "OperationIncomplete",
        78 => "CommandResultSchemaViolation",
        79 => "UnknownReplWriteConcern",
        80 => "RoleDataInconsistent",
        81 => "NoMatchParseContext",
        82 => "NoProgressMade",
        83 => "RemoteResultsUnavailable",
        85 => "IndexOptionsConflict",
        86 => "IndexKeySpecsConflict",
        87 => "CannotSplit",
        89 => "NetworkTimeout",
        90 => "CallbackCanceled",
        91 => "ShutdownInProgress",
        92 => "SecondaryAheadOfPrimary",
        93 => "InvalidReplicaSetConfig",
        94 => "NotYetInitialized",
        95 => "NotSecondary",
        96 => "OperationFailed",
        97 => "NoProjectionFound",
        98 => "DBPathInUse",
        100 => "UnsatisfiableWriteConcern",
        101 => "OutdatedClient",
        102 => "IncompatibleAuditMetadata",
        103 => "NewReplicaSetConfigurationIncompatible",
        104 => "NodeNotElectable",
        105 => "IncompatibleShardingMetadata",
        106 => "DistributedClockSkewed",
        107 => "LockFailed",
        108 => "InconsistentReplicaSetNames",
        109 => "ConfigurationInProgress",
        110 => "CannotInitializeNodeWithData",
        111 => "NotExactValueField",
        112 => "WriteConflict",
        113 => "InitialSyncFailure",
        114 => "InitialSyncOplogSourceMissing",
        115 => "CommandNotSupported",
        116 => "DocTooLargeForCapped",
        117 => "ConflictingOperationInProgress",
        118 => "NamespaceNotSharded",
        119 => "InvalidSyncSource",
        120 => "OplogStartMissing",
        121 => "DocumentValidationFailure",
        123 => "NotAReplicaSet",
        124 => "IncompatibleElectionProtocol",
        125 => "CommandFailed",
        126 => "RPCProtocolNegotiationFailed",
        127 => "UnrecoverableRollbackError",
        128 => "LockNotFound",
        129 => "LockStateChangeFailed",
        130 => "SymbolNotFound",
        131 => "RLPInitializationFailed",
        133 => "FailedToSatisfyReadPreference",
        134 => "ReadConcernMajorityNotAvailableYet",
        135 => "StaleTerm",
        136 => "CappedPositionLost",
        137 => "IncompatibleShardingConfigVersion",
        138 => "RemoteOplogStale",
        139 => "JSInterpreterFailure",
        140 => "InvalidSSLConfiguration",
        141 => "SSLHandshakeFailed",
        142 => "JSUncatchableError",
        143 => "CursorInUse",
        144 => "IncompatibleCatalogManager",
        145 => "PooledConnectionsDropped",
        146 => "ExceededMemoryLimit",
        147 => "ZLibError",
        148 => "ReadConcernMajorityNotEnabled",
        149 => "NoConfigPrimary",
        150 => "StaleEpoch",
        151 => "OperationCannotBeBatched",
        152 => "OplogOutOfOrder",
        153 => "ChunkTooBig",
        154 => "InconsistentShardIdentity",
        155 => "CannotApplyOplogWhilePrimary",
        157 => "CanRepairToDowngrade",
        158 => "MustUpgrade",
        159 => "DurationOverflow",
        160 => "MaxStalenessOutOfRange",
        161 => "IncompatibleCollationVersion",
        162 => "CollectionIsEmpty",
        163 => "ZoneStillInUse",
        164 => "InitialSyncActive",
        165 => "ViewDepthLimitExceeded",
        166 => "CommandNotSupportedOnView",
        167 => "OptionNotSupportedOnView",
        168 => "InvalidPipelineOperator",
        169 => "CommandOnShardedViewNotSupportedOnMongod",
        170 => "TooManyMatchingDocuments",
        171 => "CannotIndexParallelArrays",
        172 => "TransportSessionClosed",
        173 => "TransportSessionNotFound",
        174 => "TransportSessionUnknown",
        175 => "QueryPlanKilled",
        176 => "FileOpenFailed",
        177 => "ZoneNotFound",
        178 => "RangeOverlapConflict",
        179 => "WindowsPdhError",
        180 => "BadPerfCounterPath",
        181 => "AmbiguousIndexKeyPattern",
        182 => "InvalidViewDefinition",
        183 => "ClientMetadataMissingField",
        184 => "ClientMetadataAppNameTooLarge",
        185 => "ClientMetadataDocumentTooLarge",
        186 => "ClientMetadataCannotBeMutated",
        187 => "LinearizableReadConcernError",
        188 => "IncompatibleServerVersion",
        189 => "PrimarySteppedDown",
        190 => "MasterSlaveConnectionFailure",
        192 => "FailPointEnabled",
        194 => "BalancerInterrupted",
        195 => "ViewPipelineMaxSizeExceeded",
        197 => "InvalidIndexSpecificationOption",
        199 => "ReplicaSetMonitorRemoved",
        200 => "ChunkRangeCleanupPending",
        201 => "CannotBuildIndexKeys",
        202 => "NetworkInterfaceExceededTimeLimit",
        203 => "ShardingStateNotInitialized",
        204 => "TimeProofMismatch",
        205 => "ClusterTimeFailsRateLimiter",
        206 => "NoSuchSession",
        207 => "InvalidUUID",
        208 => "TooManyLocks",
        209 => "StaleClusterTime",
        210 => "CannotVerifyAndSignLogicalTime",
        211 => "KeyNotFound",
        212 => "IncompatibleRollbackAlgorithm",
        213 => "DuplicateSession",
        214 => "AuthenticationRestrictionUnmet",
        215 => "DatabaseDropPending",
        216 => "ElectionInProgress",
        217 => "IncompleteTransactionHistory",
        218 => "UpdateOperationFailed",
        219 => "FTDCPathNotSet",
        220 => "FTDCPathAlreadySet",
        221 => "IndexModified",
        222 => "CloseChangeStream",
        223 => "IllegalOpMsgFlag",
        224 => "QueryFeatureNotAllowed",
        225 => "TransactionTooOld",
        226 => "AtomicityFailure",
        227 => "CannotImplicitlyCreateCollection",
        228 => "SessionTransferIncomplete",
        229 => "MustDowngrade",
        230 => "DNSHostNotFound",
        231 => "DNSProtocolError",
        232 => "MaxSubPipelineDepthExceeded",
        233 => "TooManyDocumentSequences",
        234 => "RetryChangeStream",
        235 => "InternalErrorNotSupported",
        236 => "ForTestingErrorExtraInfo",
        237 => "CursorKilled",
        238 => "NotImplemented",
        239 => "SnapshotTooOld",
        240 => "DNSRecordTypeMismatch",
        241 => "ConversionFailure",
        242 => "CannotCreateCollection",
        243 => "IncompatibleWithUpgradedServer",
        244 => "NOT_YET_AVAILABLE_TransactionAborted",
        245 => "BrokenPromise",
        246 => "SnapshotUnavailable",
        247 => "ProducerConsumerQueueBatchTooLarge",
        248 => "ProducerConsumerQueueEndClosed",
        249 => "StaleDbVersion",
        250 => "StaleChunkHistory",
        251 => "NoSuchTransaction",
        252 => "ReentrancyNotAllowed",
        253 => "FreeMonHttpInFlight",
        254 => "FreeMonHttpTemporaryFailure",
        255 => "FreeMonHttpPermanentFailure",
        256 => "TransactionCommitted",
        257 => "TransactionTooLarge",
        258 => "UnknownFeatureCompatibilityVersion",
        259 => "KeyedExecutorRetry",
        260 => "InvalidResumeToken",
        261 => "TooManyLogicalSessions",
        262 => "ExceededTimeLimit",
        263 => "OperationNotSupportedInTransaction",
        264 => "TooManyFilesOpen",
        265 => "OrphanedRangeCleanUpFailed",
        266 => "FailPointSetFailed",
        267 => "PreparedTransactionInProgress",
        268 => "CannotBackup",
        269 => "DataModifiedByRepair",
        270 => "RepairedReplicaSetNode",
        271 => "JSInterpreterFailureWithStack",
        272 => "MigrationConflict",
        273 => "ProducerConsumerQueueProducerQueueDepthExceeded",
        274 => "ProducerConsumerQueueConsumed",
        275 => "ExchangePassthrough",
        276 => "IndexBuildAborted",
        277 => "AlarmAlreadyFulfilled",
        278 => "UnsatisfiableCommitQuorum",
        279 => "ClientDisconnect",
        280 => "ChangeStreamFatalError",
        281 => "TransactionCoordinatorSteppingDown",
        282 => "TransactionCoordinatorReachedAbortDecision",
        283 => "WouldChangeOwningShard",
        284 => "ForTestingErrorExtraInfoWithExtraInfoInNamespace",
        285 => "IndexBuildAlreadyInProgress",
        286 => "ChangeStreamHistoryLost",
        287 => "TransactionCoordinatorDeadlineTaskCanceled",
        288 => "ChecksumMismatch",
        289 => "WaitForMajorityServiceEarlierOpTimeAvailable",
        290 => "TransactionExceededLifetimeLimitSeconds",
        291 => "NoQueryExecutionPlans",
        292 => "QueryExceededMemoryLimitNoDiskUseAllowed",
        293 => "InvalidSeedList",
        294 => "InvalidTopologyType",
        295 => "InvalidHeartBeatFrequency",
        296 => "TopologySetNameRequired",
        297 => "HierarchicalAcquisitionLevelViolation",
        298 => "InvalidServerType",
        299 => "OCSPCertificateStatusRevoked",
        300 => "RangeDeletionAbandonedBecauseCollectionWithUUIDDoesNotExist",
        301 => "DataCorruptionDetected",
        302 => "OCSPCertificateStatusUnknown",
        303 => "SplitHorizonChange",
        306 => "ReadThroughCacheLookupCanceled",
        307 => "RangeDeletionAbandonedBecauseTaskDocumentDoesNotExist",
        308 => "CurrentConfigNotCommittedYet",
        309 => "ExhaustCommandFinished",
        310 => "PeriodicJobIsStopped",
        311 => "TransactionCoordinatorCanceled",
        312 => "OperationIsKilledAndDelisted",
        313 => "ResumableRangeDeleterDisabled",
        314 => "ObjectIsBusy",
        315 => "TooStaleToSyncFromSource",
        316 => "QueryTrialRunCompleted",
        317 => "ConnectionPoolExpired",
        318 => "ForTestingOptionalErrorExtraInfo",
        319 => "MovePrimaryInProgress",
        322 => "APIVersionError",
        323 => "APIStrictError",
        324 => "APIDeprecationError",
        326 => "OplogQueryMinTsMissing",
        330 => "SkipCommandExecution",
        331 => "FailedToRunWithReplyBuilder",
        332 => "CannotDowngrade",
        333 => "ServiceExecutorInShutdown",
        334 => "MechanismUnavailable",
        336 => "TimeseriesBucketCleared",
        337 => "AuthenticationAbandoned",
        338 => "ReshardCollectionInProgress",
        339 => "NoSuchReshardCollection",
        340 => "ReshardCollectionCommitted",
        341 => "ReshardCollectionAborted",
        342 => "ReshardingCriticalSectionTimeout",
        343 => "ShardCannotRefreshDueToLocksHeld",
        344 => "AuditingNotEnabled",
        345 => "RuntimeAuditConfigurationNotEnabled",
        346 => "ChangeStreamInvalidated",
        347 => "APIMismatchError",
        348 => "ChangeStreamTopologyChange",
        349 => "KeyPatternShorterThanBound",
        350 => "ReshardCollectionTruncatedError",
        351 => "ChangeStreamStartAfterInvalidate",
        352 => "UnsupportedOpQueryCommand",
        354 => "LoadBalancerSupportMismatch",
        355 => "InterruptedDueToStorageChange",
        356 => "TxnRetryCounterTooOld",
        357 => "InvalidBSONType",
        358 => "InternalTransactionNotSupported",
        359 => "CannotConvertIndexToUnique",
        360 => "PlacementVersionRefreshCanceled",
        361 => "CollectionUUIDMismatch",
        362 => "FutureAlreadyRetrieved",
        363 => "RetryableTransactionInProgress",
        365 => "TemporarilyUnavailable",
        366 => "WouldChangeOwningShardDeletedNoDocument",
        367 => "FLECompactionPlaceholder",
        369 => "FLETransactionAbort",
        370 => "CannotDropShardKeyIndex",
        371 => "UserWritesBlocked",
        372 => "CloseConnectionForShutdownCommand",
        373 => "InternalTransactionsExhaustiveFindHasMore",
        374 => "TransactionAPIMustRetryTransaction",
        375 => "TransactionAPIMustRetryCommit",
        376 => "ChangeStreamNotEnabled",
        377 => "FLEMaxTagLimitExceeded",
        378 => "NonConformantBSON",
        379 => "DatabaseMetadataRefreshCanceled",
        380 => "RequestAlreadyFulfilled",
        381 => "ReshardingCoordinatorServiceConflictingOperationInProgress",
        382 => "RemoteCommandExecutionError",
        383 => "CollectionIsEmptyLocally",
        384 => "ConnectionError",
        385 => "ConflictingServerlessOperation",
        386 => "DuplicateKeyId",
        387 => "EncounteredFLEPayloadWhileApplyingHmac",
        388 => "TransactionTooLargeForCache",
        389 => "LibmongocryptError",
        390 => "InvalidSignature",
        391 => "ReauthenticationRequired",
        392 => "InvalidJWT",
        393 => "InvalidTenantId",
        395 => "TruncatedSerialization",
        396 => "IndexInformationTooLarge",
        398 => "StreamTerminated",
        400 => "CannotUpgrade",
        401 => "ResumeTenantChangeStream",
        402 => "ResourceExhausted",
        403 => "UnsupportedShardingEventNotification",
        404 => "LDAPRoleAcquisitionError",
        405 => "CannotCreateChunkDistribution",
        406 => "MigrationBlockingOperationCoordinatorCleaningUp",
        407 => "PooledConnectionAcquisitionExceededTimeLimit",
        408 => "CannotInsertTimeseriesBucketsWithMixedSchema",
        409 => "TimeseriesBucketCompressionFailed",
        410 => "TimeseriesBucketFrozen",
        411 => "QueryRejectedBySettings",
        412 => "UpdatesStillPending",
        413 => "TransactionParticipantFailedUnyield",
        414 => "AddOrRemoveShardInProgress",
        415 => "StreamProcessorDoesNotExist",
        416 => "StreamProcessorAlreadyExists",
        417 => "StreamProcessorWorkerShuttingDown",
        418 => "StreamProcessorWorkerOutOfMemory",
        419 => "StreamProcessorKafkaConnectionError",
        420 => "StreamProcessorInvalidOptions",
        421 => "StreamProcessorAtlasConnectionError",
        422 => "StreamProcessorAtlasUnauthorizedError",
        423 => "StreamProcessorSourceDocTooLarge",
        424 => "StreamProcessorTooManyOutputTargets",
        425 => "StreamProcessorCannotResumeFromSource",
        426 => "IndexIsEmpty",
        427 => "DbCheckSecondaryBatchTimeout",
        428 => "DbCheckAttemptOnClusteredCollectionIdIndex",
        429 => "DbCheckInconsistentHash",
        430 => "IndexKeyOrderViolation",
        431 => "ChunkMetadataInconsistency",
        432 => "OfflineValidationFailedToComplete",
        433 => "AdmissionQueueOverflow",
        434 => "NoDistinctScansForDistinctEligibleQuery",
        435 => "QueryStatsFailedToRecord",
        436 => "StreamProcessorHTTPSConnectionError",
        440 => "StreamProcessorExternalFunctionConnectionError",
        442 => "RetryMultiPlanning",
        443 => "StreamProcessorBlobStorageRetryableError",
        444 => "StreamProcessorBlobStorageError",
        445 => "MetadataRefreshCanceledDueToFCVTransition",
        446 => "ClusterUMCErrorWithWriteConcernError",
        447 => "ObjectAlreadyExists",
        448 => "StreamProcessorInvalidNamespace",
        449 => "RateLimitExceeded",
        450 => "PooledConnectionAcquisitionRejected",
        451 => "StreamProcessorBlobStorageTokenExpired",
        452 => "ReleaseMemoryShardError",
        453 => "InterruptedDueToReshardingCriticalSection",
        454 => "ReplayClientConfigurationError",
        455 => "ReplayClientNotConnected",
        456 => "ReplayClientFailedToProcessBSON",
        457 => "ReplayClientInternalError",
        458 => "ReplayClientSessionSchedulerError",
        459 => "ReplayClientSessionSimulationError",
        460 => "StreamProcessorKinesisConnectionError",
        461 => "StreamProcessorKinesisError",
        462 => "IngressRequestRateLimitExceeded",
        463 => "StreamProcessorKinesisRetryableError",
        464 => "ShardRemovedError",
        465 => "PlacementHistoryInitializationInProgress",
        466 => "SchemaRegistryNonRetryableError",
        467 => "StreamProcessorRetryableIcebergError",
        468 => "StreamProcessorStartupRetryableError",
        469 => "SchemaRegistryConnectionError",
        470 => "StreamProcessorAtlasConnectionErrorDuringFirstStart",
        471 => "InterruptedDueToAddShard",
        472 => "InvalidBSONColumn",
        473 => "InterruptedDueToOverload",
        474 => "ReshardCollectionQuiescing",
        475 => "ReshardCollectionInterruptedDueToFCVChange",
        476 => "ReshardCollectionMissingAbortReason",
        477 => "CollectionBecameView",
        478 => "StreamProcessorPrivateNetworkingError",
        479 => "IFRFlagRetry",
        480 => "UnrecognizedIFRFlag",
        481 => "StreamProcessorBadChangeStreamPipeline",
        482 => "MaxNumberOfOrPlansExceeded",
        483 => "OpCtxKilledOnMarkKillOpsExempt",
        484 => "KeyExists",
        485 => "InterruptedDueToTimeseriesUpgradeDowngrade",
        486 => "StreamProcessorKafkaThrottled",
        487 => "PlacementHistoryInitializationMissing",
        488 => "PrimaryOnlyServiceInitializing",
        489 => "SearchRequestRejectedDueToOverload",
        490 => "ReplanningRequired",
        491 => "CommandNotSupportedOnLegacyTimeseriesBucketsNamespace",
        492 => "StreamProcessorPubSubAuthenticationError",
        493 => "StreamProcessorPubSubPermissionDeniedError",
        494 => "StreamProcessorPubSubConnectionError",
        495 => "TimeseriesBucketMetadataInconsistent",
        496 => "ReshardingValidationIncompleteData",
        497 => "StreamProcessorMergeExpressionError",
        498 => "InvalidOpMsgSize",
        499 => "MultipleOpMsgBodySections",
        500 => "DuplicateOpMsgDocumentSequence",
        501 => "UnknownOpMsgSectionKind",
        502 => "MissingOpMsgBodySection",
        503 => "DuplicateOpMsgField",
        504 => "StreamProcessorIcebergRetryableError",
        506 => "NodeInStepDownPeriod",
        507 => "ReplicaSetWritesBlocked",
        508 => "SearchIndexManagementHostUnreachable",
        509 => "TooManyOpenTransactions",
        510 => "GeoKeyExtractionFailed",
        511 => "GeoKeyExtractionFailedTimeseries",
        513 => "StreamProcessorAtlasRetryableUserError",
        514 => "LightweightStepdownConflict",
        515 => "ConnectionClosedByPeer",
        516 => "ConnectionEstablishmentTimeout",
        517 => "InvalidExtensionVTable",
        518 => "ExtensionSerializationError",
        519 => "ExtensionError",
        520 => "DDLCoordinatorMustRetryDueToFCVTransition",
        521 => "QueryMemoryLimitExceeded",
        522 => "RetryBackoff",
        523 => "InvalidBSONFromJavaScript",
        524 => "CommitPendingNamespaceOrUUID",
        525 => "BSONInternalError",
        526 => "StreamProcessorPreviewConnectTimeout",
        527 => "StreamProcessorMaterializeError",
        528 => "KMIPRetryableError",
        529 => "ZeroCEEstimate",
        530 => "SearchRequestCanceledDueToOverload",
        531 => "ExtensionUnsupportedCapabilityVersion",
        532 => "PrepareConflict",
        533 => "StreamProcessorEventBridgeConnectionError",
        534 => "StreamProcessorPreviewSuperseded",
        535 => "ReshardingPreconditionFailure",
        536 => "ReshardingPostconditionFailure",
        537 => "ChangeStreamEndOfTransactionBackfillRequired",
        539 => "ChangeStreamResumedTokenFilteredOut",
        540 => "ChangeStreamErrorEventBypass",
        541 => "UnsupportedParallelPlan",
        542 => "StreamProcessorLateDocument",
        543 => "ChangeStreamEndOfTransactionEvicted",
        9001 => "SocketException",
        10003 => "CannotGrowDocumentInCappedNamespace",
        10058 => "LegacyNotPrimary",
        10107 => "NotWritablePrimary",
        10334 => "BSONObjectTooLarge",
        11000 => "DuplicateKey",
        11600 => "InterruptedAtShutdown",
        11601 => "Interrupted",
        11602 => "InterruptedDueToReplStateChange",
        12586 => "BackgroundOperationInProgressForDatabase",
        12587 => "BackgroundOperationInProgressForNamespace",
        13113 => "MergeStageNoMatchingDocument",
        13297 => "DatabaseDifferCase",
        13388 => "StaleConfig",
        13435 => "NotPrimaryNoSecondaryOk",
        13436 => "NotPrimaryOrSecondary",
        14031 => "OutOfDiskSpace",
        28769 => "NamespaceCannotBeSharded",
        31082 => "SearchNotEnabled",
        40413 => "IDLDuplicateField",
        40414 => "IDLFailedToParse",
        40415 => "IDLUnknownField",
        46841 => "ClientMarkedKilled",
        50768 => "NotARetryableWriteCommand",
        50915 => "BackupCursorOpenConflictWithCheckpoint",
        56846 => "ConfigServerUnreachable",
        57986 => "RetryableInternalTransactionNotSupported",
        91331 => "RetriableRemoteCommandFailure",
        640570 => "IllegalChangeToExpectedShardVersion",
        640571 => "IllegalChangeToExpectedDatabaseVersion",
        1003141 => "RemoveShardDrainingInProgress",
        4662500 => "IDLUnknownFieldPossibleMongocryptd",
        4938500 => "IndexNotFoundCachedPlan",
        6371402 => "EncryptedFindAndModifyNewNotSupported",
        9737301 => "UnsupportedCbrNode",
        9751901 => "HistogramCEFailure",
        9751902 => "SamplingCEFailure",
        9751903 => "CEFailure",
        10045600 => "InterruptedDueToFCVChange",
        10171600 => "ReadThroughCacheTimeMonotonicityViolation",
        _ => "",
    }
}
impl From<std::io::Error> for Err {
    fn from(e: std::io::Error) -> Err {
        let code = if crate::base::sys::is_disk_full(&e) { 14031 } else { 1 };
        Err { code, msg: format!("storage error: {e}"), extra: vec![] }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn fields() {
        let (a, b) = (missing::<()>("create.capped").unwrap_err(), unknown_field::<()>("create.x").unwrap_err());
        assert_eq!((a.code, &*a.msg), (40414, "BSON field 'create.capped' is missing but a required field"));
        assert_eq!((b.code, &*b.msg), (40415, "BSON field 'create.x' is an unknown field."));
        assert!(a.extra.is_empty() && fault(1, "x").msg == "x");
    }
    #[test]
    fn values_stay_out_of_the_log() {
        let said = |m: &str| Err { code: 11000, msg: m.into(), extra: vec![] }.in_log();
        assert_eq!(said(r#"index: a_1 collation: {} dup key: { a: "x } \" }", b: { c: 1 } } there"#), "index: a_1 collation: {…} dup key: {…} there");
        assert_eq!(said(r#"no "braces" here"#), r#"no "braces" here"#);
    }
    #[test]
    fn names() {
        assert_eq!([code_text(2), code_text(31234567), code_text(0)], ["BadValue", "Location31234567", "OK"]);
    }
}
