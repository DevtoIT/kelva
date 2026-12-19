use std::collections::BTreeMap;
use std::error::Error;
use std::fmt;
use std::io::{self, BufWriter, Write};
use std::path::{Component, Path};
use std::process::ExitCode;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::ir::{
    IrEnumSchema, IrRpcEndpoint, IrStructSchema, IrTupleSchema, IrType, IrUnionSchema, SsrIrModule,
};

pub const PLUGIN_PROTOCOL_VERSION: u32 = 1;

pub type PluginOptions = serde_json::Map<String, serde_json::Value>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PluginKind {
    View,
    Transport,
    Discover,
}

impl fmt::Display for PluginKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::View => f.write_str("view"),
            Self::Transport => f.write_str("transport"),
            Self::Discover => f.write_str("discover"),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AssetManifestSummary {
    pub chunk_base: String,
    #[serde(default)]
    pub has_nav: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stylesheet: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscoverContext {
    #[serde(default)]
    pub project_root: String,
    #[serde(default)]
    pub source_files: Vec<String>,
    #[serde(default)]
    pub options: PluginOptions,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct DiscoverOutput {
    #[serde(default)]
    pub type_pool: Vec<IrType>,
    #[serde(default)]
    pub structs: Vec<IrStructSchema>,
    #[serde(default)]
    pub enums: Vec<IrEnumSchema>,
    #[serde(default)]
    pub tuples: Vec<IrTupleSchema>,
    #[serde(default)]
    pub unions: Vec<IrUnionSchema>,
    #[serde(default)]
    pub rpcs: Vec<IrRpcEndpoint>,
    #[serde(default)]
    pub handle_tags: BTreeMap<u16, String>,
    #[serde(default)]
    pub rpc_meta: BTreeMap<u32, serde_json::Value>,
    #[serde(default)]
    pub files: Vec<GeneratedFile>,
    #[serde(default)]
    pub diagnostics: Vec<PluginDiagnostic>,
}

mod arc_serde {
    use std::sync::Arc;

    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    pub(super) fn serialize<T: Serialize, S: Serializer>(
        val: &Arc<T>,
        s: S,
    ) -> Result<S::Ok, S::Error> {
        val.as_ref().serialize(s)
    }

    pub(super) fn deserialize<'de, T: Deserialize<'de>, D: Deserializer<'de>>(
        d: D,
    ) -> Result<Arc<T>, D::Error> {
        T::deserialize(d).map(Arc::new)
    }

    pub(super) fn deserialize_opt<'de, T: Deserialize<'de>, D: Deserializer<'de>>(
        d: D,
    ) -> Result<Option<Arc<T>>, D::Error> {
        Option::<T>::deserialize(d).map(|opt| opt.map(Arc::new))
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ViewEmitContext {
    #[serde(default)]
    pub project_root: String,
    #[serde(with = "arc_serde")]
    pub ir: Arc<SsrIrModule>,
    #[serde(default)]
    pub assets: AssetManifestSummary,
    #[serde(default)]
    pub rpc_meta: BTreeMap<u32, serde_json::Value>,
    #[serde(default)]
    pub options: PluginOptions,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ViewEmitOutput {
    #[serde(default)]
    pub files: Vec<GeneratedFile>,
    #[serde(default)]
    pub diagnostics: Vec<PluginDiagnostic>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub view_abi: Option<serde_json::Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TransportEmitContext {
    #[serde(default)]
    pub project_root: String,
    #[serde(with = "arc_serde")]
    pub ir: Arc<SsrIrModule>,
    #[serde(default)]
    pub assets: AssetManifestSummary,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub view_abi: Option<serde_json::Value>,
    #[serde(default)]
    pub options: PluginOptions,
}

#[derive(Debug, Clone, PartialEq)]
pub enum PluginEnvelope {
    Discover {
        protocol_version: u32,
        context: DiscoverContext,
    },
    View {
        protocol_version: u32,
        context: ViewEmitContext,
    },
    Transport {
        protocol_version: u32,
        context: TransportEmitContext,
    },
}

impl Serialize for PluginEnvelope {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;
        match self {
            Self::Discover {
                protocol_version,
                context,
            } => {
                let mut st = serializer.serialize_struct("PluginEnvelope", 5)?;
                st.serialize_field("kind", "discover")?;
                st.serialize_field("protocol_version", protocol_version)?;
                st.serialize_field("project_root", &context.project_root)?;
                st.serialize_field("source_files", &context.source_files)?;
                st.serialize_field("options", &context.options)?;
                st.end()
            }
            Self::View {
                protocol_version,
                context,
            } => {
                let mut st = serializer.serialize_struct("PluginEnvelope", 7)?;
                st.serialize_field("kind", "view")?;
                st.serialize_field("protocol_version", protocol_version)?;
                st.serialize_field("project_root", &context.project_root)?;
                st.serialize_field("ir", context.ir.as_ref())?;
                st.serialize_field("assets", &context.assets)?;
                st.serialize_field("rpc_meta", &context.rpc_meta)?;
                st.serialize_field("options", &context.options)?;
                st.end()
            }
            Self::Transport {
                protocol_version,
                context,
            } => {
                let field_count = 6 + usize::from(context.view_abi.is_some());
                let mut st = serializer.serialize_struct("PluginEnvelope", field_count)?;
                st.serialize_field("kind", "transport")?;
                st.serialize_field("protocol_version", protocol_version)?;
                st.serialize_field("project_root", &context.project_root)?;
                st.serialize_field("ir", context.ir.as_ref())?;
                st.serialize_field("assets", &context.assets)?;
                if let Some(view_abi) = &context.view_abi {
                    st.serialize_field("view_abi", view_abi)?;
                }
                st.serialize_field("options", &context.options)?;
                st.end()
            }
        }
    }
}

impl<'de> Deserialize<'de> for PluginEnvelope {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        struct RawPluginEnvelope {
            kind: PluginKind,
            protocol_version: u32,
            #[serde(default)]
            project_root: String,
            #[serde(default)]
            source_files: Vec<String>,
            #[serde(default, deserialize_with = "arc_serde::deserialize_opt")]
            ir: Option<Arc<SsrIrModule>>,
            #[serde(default)]
            assets: AssetManifestSummary,
            #[serde(default)]
            rpc_meta: BTreeMap<u32, serde_json::Value>,
            #[serde(default)]
            view_abi: Option<serde_json::Value>,
            #[serde(default)]
            options: PluginOptions,
        }

        let raw = RawPluginEnvelope::deserialize(deserializer)?;
        match raw.kind {
            PluginKind::Discover => Ok(Self::Discover {
                protocol_version: raw.protocol_version,
                context: DiscoverContext {
                    project_root: raw.project_root,
                    source_files: raw.source_files,
                    options: raw.options,
                },
            }),
            PluginKind::View => {
                let ir = raw
                    .ir
                    .ok_or_else(|| serde::de::Error::missing_field("ir"))?;
                Ok(Self::View {
                    protocol_version: raw.protocol_version,
                    context: ViewEmitContext {
                        project_root: raw.project_root,
                        ir,
                        assets: raw.assets,
                        rpc_meta: raw.rpc_meta,
                        options: raw.options,
                    },
                })
            }
            PluginKind::Transport => {
                let ir = raw
                    .ir
                    .ok_or_else(|| serde::de::Error::missing_field("ir"))?;
                Ok(Self::Transport {
                    protocol_version: raw.protocol_version,
                    context: TransportEmitContext {
                        project_root: raw.project_root,
                        ir,
                        assets: raw.assets,
                        view_abi: raw.view_abi,
                        options: raw.options,
                    },
                })
            }
        }
    }
}

impl PluginEnvelope {
    pub const fn protocol_version(&self) -> u32 {
        match self {
            Self::Discover {
                protocol_version, ..
            }
            | Self::View {
                protocol_version, ..
            }
            | Self::Transport {
                protocol_version, ..
            } => *protocol_version,
        }
    }

    pub const fn kind(&self) -> PluginKind {
        match self {
            Self::Discover { .. } => PluginKind::Discover,
            Self::View { .. } => PluginKind::View,
            Self::Transport { .. } => PluginKind::Transport,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GeneratedFile {
    pub path: String,
    pub content: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiagnosticLevel {
    Error,
    Warning,
    Info,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginDiagnostic {
    pub level: DiagnosticLevel,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_file: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub span_start: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub span_end: Option<u32>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginResponse {
    #[serde(default)]
    pub files: Vec<GeneratedFile>,
    #[serde(default)]
    pub diagnostics: Vec<PluginDiagnostic>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PathValidationError {
    Empty,
    ContainsNul,
    ContainsBackslash,
    AbsolutePath,
    WindowsDrivePrefix,
    ParentTraversal,
    CurrentDirComponent,
    EmptySegment,
    TrailingSeparator,
}

impl fmt::Display for PathValidationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => f.write_str("output path is empty"),
            Self::ContainsNul => f.write_str("output path contains NUL byte"),
            Self::ContainsBackslash => f.write_str("output path must not contain backslashes"),
            Self::AbsolutePath => f.write_str("output path must be relative"),
            Self::WindowsDrivePrefix => f.write_str("output path must not contain a drive prefix"),
            Self::ParentTraversal => f.write_str("output path must not contain '..' traversal"),
            Self::CurrentDirComponent => f.write_str("output path must not contain '.' components"),
            Self::EmptySegment => f.write_str("output path must not contain empty path segments"),
            Self::TrailingSeparator => {
                f.write_str("output path must not end with a path separator")
            }
        }
    }
}

impl Error for PathValidationError {}

#[derive(Debug)]
pub enum PluginError {
    UnsupportedProtocolVersion {
        expected: u32,
        got: u32,
    },
    KindMismatch {
        expected: PluginKind,
        got: PluginKind,
    },
    InvalidOutputPath {
        path: String,
        source: PathValidationError,
    },
    Io(io::Error),
    Json(serde_json::Error),
    Message(String),
}

impl PluginError {
    pub fn message(msg: impl Into<String>) -> Self {
        Self::Message(msg.into())
    }
}

impl fmt::Display for PluginError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnsupportedProtocolVersion { expected, got } => write!(
                f,
                "unsupported plugin protocol version {got} (expected {expected})"
            ),
            Self::KindMismatch { expected, got } => {
                write!(f, "plugin kind mismatch: expected {expected}, got {got}")
            }
            Self::InvalidOutputPath { path, source } => {
                write!(f, "invalid output path {path:?}: {source}")
            }
            Self::Io(err) => write!(f, "plugin I/O error: {err}"),
            Self::Json(err) => write!(f, "plugin JSON error: {err}"),
            Self::Message(msg) => f.write_str(msg),
        }
    }
}

impl Error for PluginError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::InvalidOutputPath { source, .. } => Some(source),
            Self::Io(err) => Some(err),
            Self::Json(err) => Some(err),
            Self::UnsupportedProtocolVersion { .. }
            | Self::KindMismatch { .. }
            | Self::Message(_) => None,
        }
    }
}

impl From<io::Error> for PluginError {
    fn from(err: io::Error) -> Self {
        Self::Io(err)
    }
}

impl From<serde_json::Error> for PluginError {
    fn from(err: serde_json::Error) -> Self {
        Self::Json(err)
    }
}

pub trait ViewPlugin: Send + Sync {
    fn name(&self) -> &str;

    fn discover(&self, _ctx: &DiscoverContext) -> Result<DiscoverOutput, PluginError> {
        Ok(DiscoverOutput::default())
    }

    fn emit(&self, ctx: &ViewEmitContext) -> Result<ViewEmitOutput, PluginError>;
}

pub trait TransportPlugin: Send + Sync {
    fn name(&self) -> &str;

    fn emit(&self, ctx: &TransportEmitContext) -> Result<PluginResponse, PluginError>;
}

pub fn validate_output_path(path: &str) -> Result<&Path, PathValidationError> {
    if path.is_empty() {
        return Err(PathValidationError::Empty);
    }
    let bytes = path.as_bytes();
    if bytes.contains(&0) {
        return Err(PathValidationError::ContainsNul);
    }
    if bytes.contains(&b'\\') {
        return Err(PathValidationError::ContainsBackslash);
    }
    if bytes[0] == b'/' {
        return Err(PathValidationError::AbsolutePath);
    }
    if bytes.last() == Some(&b'/') {
        return Err(PathValidationError::TrailingSeparator);
    }
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return Err(PathValidationError::WindowsDrivePrefix);
    }

    for segment in path.split('/') {
        match segment {
            "" => return Err(PathValidationError::EmptySegment),
            ".." => return Err(PathValidationError::ParentTraversal),
            "." => return Err(PathValidationError::CurrentDirComponent),
            _ => {}
        }
    }

    let p = Path::new(path);
    for component in p.components() {
        match component {
            Component::Normal(_) => {}
            Component::CurDir => return Err(PathValidationError::CurrentDirComponent),
            Component::ParentDir => return Err(PathValidationError::ParentTraversal),
            Component::RootDir => return Err(PathValidationError::AbsolutePath),
            Component::Prefix(_) => return Err(PathValidationError::WindowsDrivePrefix),
        }
    }

    Ok(p)
}

pub fn validate_generated_file_paths(files: &[GeneratedFile]) -> Result<(), PluginError> {
    for file in files {
        validate_output_path(&file.path).map_err(|source| PluginError::InvalidOutputPath {
            path: file.path.clone(),
            source,
        })?;
    }
    Ok(())
}

pub fn validate_response_paths(response: &PluginResponse) -> Result<(), PluginError> {
    validate_generated_file_paths(&response.files)
}

pub fn validate_view_output_paths(output: &ViewEmitOutput) -> Result<(), PluginError> {
    validate_generated_file_paths(&output.files)
}

pub fn validate_discover_output_paths(output: &DiscoverOutput) -> Result<(), PluginError> {
    validate_generated_file_paths(&output.files)
}

fn run_stdio_cli(result: Result<(), PluginError>) -> ExitCode {
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            let _ = writeln!(io::stderr().lock(), "{err}");
            ExitCode::FAILURE
        }
    }
}

pub fn run_view_cli(plugin: &dyn ViewPlugin) -> ExitCode {
    run_stdio_cli(execute_view_stdio(plugin))
}

fn execute_view_stdio(plugin: &dyn ViewPlugin) -> Result<(), PluginError> {
    let envelope: PluginEnvelope = serde_json::from_reader(io::stdin().lock())?;
    let protocol_version = envelope.protocol_version();
    if protocol_version != PLUGIN_PROTOCOL_VERSION {
        return Err(PluginError::UnsupportedProtocolVersion {
            expected: PLUGIN_PROTOCOL_VERSION,
            got: protocol_version,
        });
    }

    let mut stdout = BufWriter::new(io::stdout().lock());
    match envelope {
        PluginEnvelope::Discover { context, .. } => {
            let output = plugin.discover(&context)?;
            validate_discover_output_paths(&output)?;
            serde_json::to_writer(&mut stdout, &output)?;
        }
        PluginEnvelope::View { context, .. } => {
            let output = plugin.emit(&context)?;
            validate_view_output_paths(&output)?;
            serde_json::to_writer(&mut stdout, &output)?;
        }
        PluginEnvelope::Transport { .. } => {
            return Err(PluginError::KindMismatch {
                expected: PluginKind::View,
                got: PluginKind::Transport,
            });
        }
    }
    stdout.flush()?;
    Ok(())
}

pub fn run_transport_cli(plugin: &dyn TransportPlugin) -> ExitCode {
    run_stdio_cli(execute_transport_stdio(plugin))
}

fn execute_transport_stdio(plugin: &dyn TransportPlugin) -> Result<(), PluginError> {
    let envelope: PluginEnvelope = serde_json::from_reader(io::stdin().lock())?;
    let protocol_version = envelope.protocol_version();
    if protocol_version != PLUGIN_PROTOCOL_VERSION {
        return Err(PluginError::UnsupportedProtocolVersion {
            expected: PLUGIN_PROTOCOL_VERSION,
            got: protocol_version,
        });
    }

    let PluginEnvelope::Transport { context, .. } = envelope else {
        return Err(PluginError::KindMismatch {
            expected: PluginKind::Transport,
            got: envelope.kind(),
        });
    };

    let response = plugin.emit(&context)?;
    validate_response_paths(&response)?;

    let mut stdout = BufWriter::new(io::stdout().lock());
    serde_json::to_writer(&mut stdout, &response)?;
    stdout.flush()?;
    Ok(())
}
