use std::collections::HashMap;
use std::fmt;
use std::io::Read;
use std::process::{Command, Stdio};
use std::thread;

use kelvac_ir::{
    DiscoverContext, DiscoverOutput, PLUGIN_PROTOCOL_VERSION, PluginEnvelope, PluginError,
    PluginKind, PluginResponse, TransportEmitContext, TransportPlugin, ViewEmitContext,
    ViewEmitOutput, ViewPlugin, validate_discover_output_paths, validate_response_paths,
    validate_view_output_paths,
};
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::config::PluginConfig;

pub struct PluginRegistry {
    views: HashMap<String, Box<dyn ViewPlugin>>,
    transports: HashMap<String, Box<dyn TransportPlugin>>,
}

impl fmt::Debug for PluginRegistry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut views: Vec<&str> = self.views.keys().map(String::as_str).collect();
        views.sort_unstable();
        let mut transports: Vec<&str> = self.transports.keys().map(String::as_str).collect();
        transports.sort_unstable();
        f.debug_struct("PluginRegistry")
            .field("views", &views)
            .field("transports", &transports)
            .finish()
    }
}

impl Default for PluginRegistry {
    fn default() -> Self {
        Self::with_builtins()
    }
}

impl PluginRegistry {
    pub fn empty() -> Self {
        Self {
            views: HashMap::new(),
            transports: HashMap::new(),
        }
    }

    pub fn with_builtins() -> Self {
        #[allow(unused_mut)]
        let mut registry = Self::empty();

        #[cfg(feature = "view-rs")]
        registry.register_view(kelvac_view_rs::RustViewPlugin);

        #[cfg(feature = "transport-rs-hyper")]
        registry.register_transport(kelvac_transport_rs_hyper::HyperTransportPlugin);

        registry
    }

    pub fn register_view(&mut self, plugin: impl ViewPlugin + 'static) {
        self.views
            .insert(plugin.name().to_owned(), Box::new(plugin));
    }

    pub fn register_transport(&mut self, plugin: impl TransportPlugin + 'static) {
        self.transports
            .insert(plugin.name().to_owned(), Box::new(plugin));
    }

    pub fn run_discover(
        &self,
        config: &PluginConfig,
        ctx: &DiscoverContext,
    ) -> Result<DiscoverOutput, PluginError> {
        run_plugin_dispatch(
            config,
            PluginKind::Discover,
            "discover",
            "kelvac-view-",
            |name| self.views.get(name).map(|p| p.discover(ctx)),
            || PluginEnvelope::Discover {
                protocol_version: PLUGIN_PROTOCOL_VERSION,
                context: ctx.clone(),
            },
            validate_discover_output_paths,
        )
    }

    pub fn run_view(
        &self,
        config: &PluginConfig,
        ctx: &ViewEmitContext,
    ) -> Result<ViewEmitOutput, PluginError> {
        run_plugin_dispatch(
            config,
            PluginKind::View,
            "view",
            "kelvac-view-",
            |name| self.views.get(name).map(|p| p.emit(ctx)),
            || PluginEnvelope::View {
                protocol_version: PLUGIN_PROTOCOL_VERSION,
                context: ctx.clone(),
            },
            validate_view_output_paths,
        )
    }

    pub fn run_transport(
        &self,
        config: &PluginConfig,
        ctx: &TransportEmitContext,
    ) -> Result<PluginResponse, PluginError> {
        run_plugin_dispatch(
            config,
            PluginKind::Transport,
            "transport",
            "kelvac-transport-",
            |name| self.transports.get(name).map(|p| p.emit(ctx)),
            || PluginEnvelope::Transport {
                protocol_version: PLUGIN_PROTOCOL_VERSION,
                context: ctx.clone(),
            },
            validate_response_paths,
        )
    }
}

fn run_plugin_dispatch<Req, Resp>(
    config: &PluginConfig,
    kind: PluginKind,
    label: &str,
    exe_prefix: &str,
    run_builtin: impl FnOnce(&str) -> Option<Result<Resp, PluginError>>,
    build_envelope: impl FnOnce() -> Req,
    validate: impl FnOnce(&Resp) -> Result<(), PluginError>,
) -> Result<Resp, PluginError>
where
    Req: Serialize,
    Resp: DeserializeOwned,
{
    if let Some(cmd) = &config.cmd {
        let Some((program, args)) = cmd.split_first() else {
            return Err(PluginError::message(format!(
                "{label} plugin `cmd` must contain at least one executable path"
            )));
        };
        let envelope = build_envelope();
        return run_external_stdio(kind, program, args, &envelope, validate);
    }

    let Some(name) = config.plugin.as_deref() else {
        return Err(PluginError::message(format!(
            "missing plugin name or cmd for {label} plugin"
        )));
    };

    if let Some(result) = run_builtin(name) {
        let output = result?;
        validate(&output)?;
        return Ok(output);
    }

    let exe = format!("{exe_prefix}{name}");
    let envelope = build_envelope();
    run_external_stdio(kind, &exe, &[], &envelope, validate)
}

fn run_external_stdio<Req: Serialize, Resp: DeserializeOwned>(
    kind: PluginKind,
    program: &str,
    args: &[String],
    request: &Req,
    validate: impl FnOnce(&Resp) -> Result<(), PluginError>,
) -> Result<Resp, PluginError> {
    let request_bytes = serde_json::to_vec(request)?;
    let stdout_bytes = spawn_plugin_stdio(kind, program, args, &request_bytes)?;
    let response: Resp = serde_json::from_slice(&stdout_bytes)?;
    validate(&response)?;
    Ok(response)
}

fn spawn_plugin_stdio(
    kind: PluginKind,
    program: &str,
    args: &[String],
    request_bytes: &[u8],
) -> Result<Vec<u8>, PluginError> {
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .map_err(|err| {
            PluginError::message(format!("failed to spawn {kind} plugin `{program}`: {err}"))
        })?;

    let mut stdin = child
        .stdin
        .take()
        .ok_or_else(|| PluginError::message(format!("plugin `{program}` stdin unavailable")))?;
    let mut stdout = child
        .stdout
        .take()
        .ok_or_else(|| PluginError::message(format!("plugin `{program}` stdout unavailable")))?;

    let (write_res, read_res) = thread::scope(|scope| {
        let writer = scope.spawn(move || std::io::Write::write_all(&mut stdin, request_bytes));
        let mut out_bytes = Vec::new();
        let read_res = stdout.read_to_end(&mut out_bytes).map(|_| out_bytes);
        let write_res = writer.join().expect("plugin stdin thread panicked");
        (write_res, read_res)
    });

    let status = child.wait()?;
    if !status.success() {
        return Err(PluginError::message(format!(
            "{kind} plugin `{program}` exited with status {status}"
        )));
    }
    write_res?;
    let stdout_bytes = read_res?;

    Ok(stdout_bytes)
}
