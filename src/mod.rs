// Notebook cells: a page's `code` blocks run on a Jupyter kernel. The kernel lives in a
// Jupyter Server the user points the plugin at, else one the plugin runs itself; execution streams back as JSON events.
use crate::plugins::api::{Native, Plugin, RouteFuture, blocking, json_response, settings};
use anyhow::{Context, Result, anyhow, bail};
use axum::{
    body::Body,
    extract::{
        FromRequest,
        ws::{self, WebSocket, WebSocketUpgrade},
    },
    response::{IntoResponse, Response},
};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use tokio_tungstenite::tungstenite::{Message, client::IntoClientRequest};

mod introspect;
mod managed;
mod pycharm;
mod ruff;
mod uv;

pub const ID: &str = "notebook-cells";
// keep in step with version.ts (version_test.ts checks it)
const VERSION: &str = "0.4.1";
const REPO: &str = "Andarius/trame-notebook-cells";
// the Jupyter mark, for pages holding code cells
const JUPYTER_ICON: &str = "data:image/svg+xml,<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 32 32'><path fill='%23F37726' d='M3.5 13C6 4.5 26 4.5 28.5 13C23 9 9 9 3.5 13Z'/><path fill='%23F37726' d='M3.5 19C6 27.5 26 27.5 28.5 19C23 23 9 23 3.5 19Z'/><circle cx='26' cy='5' r='2.4' fill='%23767677'/><circle cx='6.5' cy='27' r='2.6' fill='%23989798'/><circle cx='7' cy='5.5' r='1.4' fill='%23616262'/></svg>";

fn settings_view(slice: &Value) -> Value {
    json!({
        "enabled": slice["enabled"] == true,
        "serverUrl": slice["serverUrl"].as_str().unwrap_or(""),
        "hasToken": slice["token"].as_str().is_some_and(|t| !t.is_empty()),
        "keymap": slice["keymap"],
        "managed": managed::view(slice),
    })
}

/// An imported editor keymap: `{name, actions: {action id: [shortcut]}}`, bounded; null resets it.
fn sanitize_keymap(raw: &Value) -> Option<Value> {
    if raw.is_null() {
        return Some(Value::Null);
    }
    let name: String = raw["name"].as_str()?.chars().take(80).collect();
    let actions: serde_json::Map<String, Value> = raw["actions"]
        .as_object()?
        .iter()
        .take(2000)
        .filter(|(id, _)| id.len() <= 120)
        .filter_map(|(id, keys)| {
            let keys: Vec<Value> = keys
                .as_array()?
                .iter()
                .filter_map(Value::as_str)
                .filter(|k| !k.is_empty() && k.len() <= 60)
                .take(8)
                .map(|k| json!(k))
                .collect();
            (!keys.is_empty()).then(|| (id.clone(), Value::Array(keys)))
        })
        .collect();
    Some(json!({"name": name, "actions": actions, "importedAt": chrono::Utc::now().to_rfc3339()}))
}

// Only the server URL and token are settable; a blank token keeps the stored one.
fn sanitize(raw: &Value) -> Value {
    let mut out = serde_json::Map::new();
    if let Some(enabled) = raw["enabled"].as_bool() {
        out.insert("enabled".into(), json!(enabled));
    }
    if let Some(url) = raw["serverUrl"].as_str() {
        let url = url.trim().trim_end_matches('/');
        if url.is_empty() || url.starts_with("http://") || url.starts_with("https://") {
            out.insert("serverUrl".into(), json!(url));
        }
    }
    if let Some(token) = raw["token"]
        .as_str()
        .map(str::trim)
        .filter(|t| !t.is_empty())
    {
        out.insert("token".into(), json!(token));
    }
    if let Some(keymap) = raw.get("keymap").and_then(sanitize_keymap) {
        out.insert("keymap".into(), keymap);
    }
    Value::Object(out)
}

#[derive(Clone)]
struct Server {
    url: String,
    token: String,
}

impl Server {
    fn from(slice: &Value) -> Result<Self> {
        let url = slice["serverUrl"]
            .as_str()
            .unwrap_or("")
            .trim_end_matches('/');
        if url.is_empty() {
            return managed::server();
        }
        Ok(Self {
            url: url.to_owned(),
            token: slice["token"].as_str().unwrap_or("").to_owned(),
        })
    }
    fn auth(&self) -> String {
        format!("token {}", self.token)
    }
    fn client() -> Result<reqwest::Client> {
        Ok(reqwest::Client::builder()
            .user_agent("trame-local")
            .timeout(std::time::Duration::from_secs(30))
            .build()?)
    }
    async fn get(&self, path: &str) -> Result<Value> {
        let res = Self::client()?
            .get(format!("{}{path}", self.url))
            .header("authorization", self.auth())
            .send()
            .await
            .context("jupyter unreachable")?;
        if !res.status().is_success() {
            bail!("jupyter {} on {path}", res.status().as_u16());
        }
        Ok(res.json().await?)
    }
    async fn post(&self, path: &str, body: Option<Value>) -> Result<Value> {
        self.send(reqwest::Method::POST, path, body).await
    }
    async fn send(
        &self,
        method: reqwest::Method,
        path: &str,
        body: Option<Value>,
    ) -> Result<Value> {
        let mut req = Self::client()?
            .request(method, format!("{}{path}", self.url))
            .header("authorization", self.auth());
        if let Some(body) = body {
            req = req.json(&body);
        }
        let res = req.send().await.context("jupyter unreachable")?;
        if !res.status().is_success() {
            bail!("jupyter {} on {path}", res.status().as_u16());
        }
        Ok(res.json().await.unwrap_or(Value::Null))
    }
    async fn delete(&self, path: &str) -> Result<()> {
        let res = Self::client()?
            .delete(format!("{}{path}", self.url))
            .header("authorization", self.auth())
            .send()
            .await
            .context("jupyter unreachable")?;
        if !res.status().is_success() {
            bail!("jupyter {} on {path}", res.status().as_u16());
        }
        Ok(())
    }
    fn local(&self) -> bool {
        let host = self.url.split_once("://").map_or("", |(_, h)| h);
        ["127.0.0.1", "localhost", "[::1]"].iter().any(|l| {
            host == *l || host.starts_with(&format!("{l}:")) || host.starts_with(&format!("{l}/"))
        })
    }
    fn ws(&self, path: &str) -> String {
        let scheme = if self.url.starts_with("https://") {
            "wss"
        } else {
            "ws"
        };
        let host = self
            .url
            .split_once("://")
            .map_or(self.url.as_str(), |(_, h)| h);
        format!("{scheme}://{host}{path}")
    }
}

// Running kernels with the notebook each one serves, from /api/sessions.
async fn kernels(server: &Server) -> Result<Value> {
    let (kernels, sessions) =
        tokio::try_join!(server.get("/api/kernels"), server.get("/api/sessions"))?;
    let path_of = |id: &str| {
        sessions
            .as_array()
            .into_iter()
            .flatten()
            .find(|s| s["kernel"]["id"] == id)
            .and_then(|s| s["path"].as_str())
            .map(str::to_owned)
    };
    let list: Vec<Value> = kernels
        .as_array()
        .into_iter()
        .flatten()
        .map(|k| {
            let id = k["id"].as_str().unwrap_or("");
            json!({"id": id, "name": k["name"], "state": k["execution_state"], "path": path_of(id),
                "lastActivity": k["last_activity"], "connections": k["connections"]})
        })
        .collect();
    Ok(json!({"kernels": list}))
}

// Jupyter's restart relaunches the kernel's first argv, so an edited spec never applies: start a new
// kernel from the spec instead, through its notebook session when one holds it (as JupyterLab's
// "Change kernel" does, so that notebook follows). Returns the id to run on.
async fn restart(server: &Server, id: &str) -> Result<Value> {
    let path = format!("/api/kernels/{id}");
    let (kernel, sessions) = tokio::try_join!(server.get(&path), server.get("/api/sessions"))?;
    let Some(name) = kernel["name"].as_str() else {
        bail!("kernel {id} has no spec name");
    };
    let session = sessions
        .as_array()
        .into_iter()
        .flatten()
        .find(|s| s["kernel"]["id"] == id)
        .and_then(|s| s["id"].as_str());
    if let Some(sid) = session {
        let s = server
            .send(
                reqwest::Method::PATCH,
                &format!("/api/sessions/{sid}"),
                Some(json!({"kernel": {"name": name}})),
            )
            .await?;
        return Ok(json!({"id": s["kernel"]["id"]}));
    }
    let fresh = server
        .post("/api/kernels", Some(json!({"name": name})))
        .await?;
    server.delete(&path).await?;
    Ok(json!({"id": fresh["id"]}))
}

// Installed kernel specs, default first; `project` marks the ones made from a project folder.
async fn kernelspecs(server: &Server) -> Result<Value> {
    let specs = server.get("/api/kernelspecs").await?;
    let default = specs["default"].as_str().unwrap_or("");
    let mut list: Vec<Value> = specs["kernelspecs"]
        .as_object()
        .into_iter()
        .flatten()
        .map(|(name, k)| {
            let spec = &k["spec"];
            json!({"name": name, "display": spec["display_name"].as_str().unwrap_or(name),
                "language": spec["language"], "project": spec["metadata"]["trame"]["project"],
                "config": spec["metadata"]["trame"]})
        })
        .collect();
    list.sort_by_key(|k| {
        (
            k["name"] != default,
            k["display"].as_str().unwrap_or("").to_lowercase(),
        )
    });
    Ok(json!({"default": default, "specs": list}))
}

const fn spec_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.')
}

/// The first `name` on PATH, absolute: Jupyter launches kernels with its own PATH.
fn on_path(name: &str) -> Option<PathBuf> {
    std::env::split_paths(&std::env::var_os("PATH")?)
        .map(|d| d.join(name))
        .find(|p| p.is_file())
}

/// On PATH, else in `~/.local/bin` or `~/.cargo/bin` (a desktop launch often lacks them on PATH).
fn user_bin(name: &str) -> Option<PathBuf> {
    on_path(name).or_else(|| {
        let home = PathBuf::from(std::env::var_os("HOME")?);
        [".local/bin", ".cargo/bin"]
            .iter()
            .map(|d| home.join(d).join(name))
            .find(|p| p.is_file())
    })
}

fn jupyter_data_dir() -> PathBuf {
    std::env::var_os("JUPYTER_DATA_DIR").map_or_else(
        || {
            let home = std::env::var_os("HOME").map_or_else(|| PathBuf::from("/"), PathBuf::from);
            if cfg!(target_os = "macos") {
                home.join("Library/Jupyter")
            } else {
                home.join(".local/share/jupyter")
            }
        },
        PathBuf::from,
    )
}

/// A project kernel's settings, as the configure dialog sends them; validated before they reach argv.
#[derive(Debug, Default, PartialEq)]
pub(super) struct ProjectKernel {
    pub(super) dir: PathBuf,
    pub(super) display: Option<String>,
    pub(super) python: Option<String>,
    pub(super) packages: Vec<String>,
    pub(super) env: serde_json::Map<String, Value>,
}

const fn package_char(c: char) -> bool {
    c.is_ascii_alphanumeric()
        || matches!(
            c,
            '-' | '_' | '.' | '[' | ']' | ',' | '<' | '>' | '=' | '!' | '~'
        )
}

fn env_key(k: &str) -> bool {
    k.chars()
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Bounds every field; the folder must hold a pyproject.toml.
pub(super) fn parse_project(body: &Value) -> Result<ProjectKernel> {
    let raw = body["path"].as_str().unwrap_or("").trim();
    if !Path::new(raw).is_absolute() {
        bail!("give the project's absolute path");
    }
    let dir = Path::new(raw).canonicalize().context("no such folder")?;
    if !dir.join("pyproject.toml").is_file() {
        bail!("no pyproject.toml in {}", dir.display());
    }
    let text = |k: &str, max: usize| {
        body[k]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.chars().take(max).collect::<String>())
    };
    let python = text("python", 40);
    if python.as_deref().is_some_and(|p| !p.chars().all(spec_char)) {
        bail!("python version: letters, digits, dots and dashes only");
    }
    let packages: Vec<String> = body["packages"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .map(str::to_owned)
        .collect();
    if packages.len() > 30 {
        bail!("at most 30 extra packages");
    }
    if let Some(bad) = packages
        .iter()
        .find(|p| p.len() > 100 || p.starts_with('-') || !p.chars().all(package_char))
    {
        bail!("not a package requirement: {bad}");
    }
    let mut env = serde_json::Map::new();
    for (k, v) in body["env"].as_object().into_iter().flatten() {
        let Some(v) = v.as_str() else { continue };
        if !env_key(k) {
            bail!("not an environment variable name: {k}");
        }
        if env.len() >= 30 || v.len() > 2000 {
            bail!("too many or too long environment variables");
        }
        env.insert(k.clone(), json!(v));
    }
    Ok(ProjectKernel {
        dir,
        display: text("display", 60),
        python,
        packages,
        env,
    })
}

/// The uv-run kernel spec: the folder's pyproject env plus ipykernel and the extras, cwd = the folder.
pub(super) fn project_spec(cfg: &ProjectKernel, uv: &Path) -> (String, Value) {
    let base = cfg
        .dir
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let slug: String = base
        .to_lowercase()
        .chars()
        .map(|c| if spec_char(c) { c } else { '-' })
        .collect();
    let name = format!("trame-{}", slug.trim_matches('-'));
    let mut argv = vec![
        json!(uv),
        json!("run"),
        json!("--directory"),
        json!(cfg.dir),
    ];
    if let Some(py) = &cfg.python {
        argv.extend([json!("--python"), json!(py)]);
    }
    for pkg in std::iter::once("ipykernel").chain(cfg.packages.iter().map(String::as_str)) {
        argv.extend([json!("--with"), json!(pkg)]);
    }
    argv.extend(
        [
            "python",
            "-m",
            "ipykernel_launcher",
            "-f",
            "{connection_file}",
        ]
        .map(|a| json!(a)),
    );
    let spec = json!({
        "argv": argv,
        "display_name": cfg.display.clone().unwrap_or_else(|| format!("{base} (uv)")),
        "language": "python",
        "env": cfg.env,
        // what the configure dialog reads back
        "metadata": {"trame": {"project": cfg.dir, "display": cfg.display, "python": cfg.python,
            "packages": cfg.packages, "env": cfg.env}},
    });
    (name, spec)
}

fn kernels_dir() -> PathBuf {
    jupyter_data_dir().join("kernels")
}

fn install_project_spec(body: &Value) -> Result<String> {
    let cfg = parse_project(body)?;
    let uv = on_path("uv").context("uv not found on PATH")?;
    let (name, spec) = project_spec(&cfg, &uv);
    let target = kernels_dir().join(&name);
    std::fs::create_dir_all(&target)?;
    std::fs::write(
        target.join("kernel.json"),
        serde_json::to_string_pretty(&spec)?,
    )?;
    Ok(name)
}

/// Removes a spec this plugin made; any other kernel spec is left alone.
fn remove_project_spec(name: &str) -> Result<()> {
    if !name.starts_with("trame-") || !name.chars().all(spec_char) || name.contains("..") {
        bail!("not a project kernel");
    }
    let dir = kernels_dir().join(name);
    let spec: Value = serde_json::from_str(
        &std::fs::read_to_string(dir.join("kernel.json")).context("no such kernel spec")?,
    )?;
    if spec["metadata"]["trame"]["project"].is_null() {
        bail!("not a project kernel");
    }
    std::fs::remove_dir_all(dir)?;
    Ok(())
}

// The kernel a cell runs on: the one asked for, else the first running one, else a new one.
async fn ensure_kernel(server: &Server, wanted: Option<&str>) -> Result<String> {
    let list = server.get("/api/kernels").await?;
    let ids: Vec<&str> = list
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|k| k["id"].as_str())
        .collect();
    if let Some(id) = wanted.filter(|w| ids.contains(w)) {
        return Ok(id.to_owned());
    }
    if let Some(id) = ids.first() {
        return Ok((*id).to_owned());
    }
    let started = server.post("/api/kernels", Some(json!({}))).await?;
    started["id"]
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| anyhow!("kernel start failed"))
}

/// Sends one event to the page; false once it went away.
async fn event(page: &mut WebSocket, value: &Value) -> bool {
    let text = ws::Message::Text(value.to_string().into());
    page.send(text).await.is_ok()
}

type Channel =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

/// A kernel's channels: shell requests go out on it, their replies and iopub messages come back.
struct Shell {
    ws: Channel,
    session: String,
}

impl Shell {
    async fn open(server: &Server, kernel: &str) -> Result<Self> {
        let session = uuid::Uuid::new_v4().to_string();
        let mut req = server
            .ws(&format!(
                "/api/kernels/{kernel}/channels?session_id={session}"
            ))
            .into_client_request()?;
        req.headers_mut()
            .insert("authorization", server.auth().parse()?);
        let (ws, _) = tokio_tungstenite::connect_async(req)
            .await
            .context("kernel channel refused")?;
        Ok(Self { ws, session })
    }

    /// Sends one shell request; returns its `msg_id`.
    async fn send(&mut self, msg_type: &str, content: Value) -> Result<String> {
        let msg_id = uuid::Uuid::new_v4().to_string();
        let request = json!({
            "header": {"msg_id": msg_id, "username": "trame", "session": self.session, "msg_type": msg_type, "version": "5.3", "date": chrono::Utc::now().to_rfc3339()},
            "parent_header": {},
            "metadata": {},
            "content": content,
            "channel": "shell",
            "buffers": [],
        });
        self.ws
            .send(Message::Text(request.to_string().into()))
            .await?;
        Ok(msg_id)
    }
}

/// One shell request (`complete_request`, …) answered by its `_reply` content; a busy kernel times out.
async fn ask(server: &Server, kernel: &str, msg_type: &str, content: Value) -> Result<Value> {
    let reply_type = msg_type.replace("_request", "_reply");
    let exchange = async {
        let mut shell = Shell::open(server, kernel).await?;
        let msg_id = shell.send(msg_type, content).await?;
        let ws = &mut shell.ws;
        while let Some(frame) = ws.next().await {
            let Message::Text(text) = frame? else {
                continue;
            };
            let Ok(m) = serde_json::from_str::<Value>(&text) else {
                continue;
            };
            if m["parent_header"]["msg_id"] == msg_id && m["header"]["msg_type"] == reply_type {
                let _ = ws.close(None).await;
                return Ok(m["content"].clone());
            }
        }
        bail!("kernel closed the channel")
    };
    tokio::time::timeout(std::time::Duration::from_secs(5), exchange)
        .await
        .map_err(|_| anyhow!("kernel busy"))?
}

fn kernel_time(m: &Value) -> Option<chrono::DateTime<chrono::FixedOffset>> {
    chrono::DateTime::parse_from_rfc3339(m["header"]["date"].as_str()?).ok()
}

// One execute_request over the kernel's websocket; iopub messages of that request become events.
async fn run_cell(settings_path: &Path, cell: &Value, page: &mut WebSocket) -> Result<()> {
    let server = Server::from(&settings::plugin(settings_path, ID))?;
    let code = cell["code"].as_str().unwrap_or("");
    let theme = if cell["theme"] == "light" {
        "light"
    } else {
        "dark"
    };
    let kernel = ensure_kernel(&server, cell["kernel"].as_str()).await?;
    event(page, &json!({"type": "start", "kernel": kernel})).await;
    let mut shell = Shell::open(&server, &kernel).await?;
    // queued ahead of the cell on the same shell; its own replies are filtered out below
    shell
        .send(
            "execute_request",
            json!({"code": introspect::plot_setup(theme), "silent": true, "store_history": false, "user_expressions": {}, "allow_stdin": false, "stop_on_error": false}),
        )
        .await?;
    let content = json!({"code": code, "silent": false, "store_history": true, "user_expressions": {}, "allow_stdin": false, "stop_on_error": true});
    let msg_id = shell.send("execute_request", content).await?;
    let ws = &mut shell.ws;
    let (mut replied, mut idle) = (false, false);
    let mut began = None; // the kernel's own clock: browser timing merges fast cells into one chunk
    while let Some(frame) = ws.next().await {
        let text = match frame? {
            Message::Text(t) => t,
            Message::Close(_) => break,
            _ => continue,
        };
        let Ok(m) = serde_json::from_str::<Value>(&text) else {
            continue;
        };
        if m["parent_header"]["msg_id"] != msg_id {
            continue;
        }
        let content = &m["content"];
        let out = match m["header"]["msg_type"].as_str().unwrap_or("") {
            "status" => {
                idle = content["execution_state"] == "idle";
                None
            }
            "execute_input" => {
                began = kernel_time(&m);
                Some(json!({"type": "input", "count": content["execution_count"]}))
            }
            "execute_reply" => {
                replied = true;
                let ms = began
                    .zip(kernel_time(&m))
                    .map(|(a, b)| (b - a).num_milliseconds());
                Some(
                    json!({"type": "reply", "status": content["status"], "count": content["execution_count"], "ms": ms}),
                )
            }
            "stream" => {
                Some(json!({"type": "stream", "name": content["name"], "text": content["text"]}))
            }
            "display_data" | "execute_result" => Some(json!({
                "type": m["header"]["msg_type"],
                "data": content["data"],
                "metadata": content["metadata"],
                "count": content["execution_count"],
            })),
            "error" => Some(
                json!({"type": "error", "ename": content["ename"], "evalue": content["evalue"], "traceback": content["traceback"]}),
            ),
            "clear_output" => Some(json!({"type": "clear_output", "wait": content["wait"]})),
            _ => None,
        };
        if let Some(out) = out
            && !event(page, &out).await
        {
            break; // the page went away
        }
        if replied && idle {
            break;
        }
    }
    let _ = ws.close(None).await;
    Ok(())
}

/// The body's kernel id: it lands in a Jupyter URL path, and kernel ids are uuids.
fn kernel_id(body: &Value) -> Option<&str> {
    body["kernel"]
        .as_str()
        .filter(|s| !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'))
}

/// The page's cell sources, bounded: they go to ruff as one notebook.
fn cell_sources(body: &Value) -> Result<Vec<String>> {
    let cells: Vec<String> = body["cells"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|c| c.as_str().unwrap_or("").to_owned())
        .collect();
    if cells.len() > 500 || cells.iter().map(String::len).sum::<usize>() > 2 << 20 {
        bail!("too many or too large cells");
    }
    Ok(cells)
}

async fn ruff_route(job: impl FnOnce() -> Result<Value> + Send + 'static) -> Response {
    match blocking(job).await {
        Ok(Ok(v)) => json_response(200, v),
        Ok(Err(e)) => json_response(400, json!({"error": format!("{e:#}")})),
        Err(_) => json_response(500, json!({"error": "ruff failed"})),
    }
}

fn failed(e: &anyhow::Error) -> Response {
    json_response(502, json!({"error": format!("{e:#}")}))
}

// Cells of a notebook on the server, for importing them into a page.
async fn notebook(server: &Server, path: &str) -> Result<Value> {
    let nb = server
        .get(&format!(
            "/api/contents/{}?type=notebook&content=1",
            path.trim_start_matches('/')
        ))
        .await?;
    let cells: Vec<Value> = nb["content"]["cells"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|c| {
            let source = match &c["source"] {
                Value::Array(parts) => parts.iter().filter_map(Value::as_str).collect::<String>(),
                Value::String(s) => s.clone(),
                _ => String::new(),
            };
            json!({"cell_type": c["cell_type"], "source": source, "outputs": c["outputs"], "count": c["execution_count"]})
        })
        .collect();
    Ok(json!({"path": path, "cells": cells}))
}

/// A cell's run: the page sends `{code, kernel, theme}` and gets the events until the kernel is idle.
/// A WebSocket, since Trame's desktop app only has whole responses.
async fn execute(settings_path: PathBuf, req: axum::extract::Request) -> Response {
    let upgrade = match WebSocketUpgrade::from_request(req, &()).await {
        Ok(upgrade) => upgrade,
        Err(e) => return e.into_response(),
    };
    upgrade.on_upgrade(async move |mut page| {
        let Some(Ok(ws::Message::Text(cell))) = page.recv().await else {
            return;
        };
        let cell = serde_json::from_str(&cell).unwrap_or(Value::Null);
        if let Err(e) = run_cell(&settings_path, &cell, &mut page).await {
            event(
                &mut page,
                &json!({"type": "failed", "error": format!("{e:#}")}),
            )
            .await;
        }
        let done = ws::CloseFrame {
            code: ws::close_code::NORMAL,
            reason: "".into(),
        };
        let _ = page.send(ws::Message::Close(Some(done))).await;
    })
}

async fn handle(
    settings_path: &Path,
    method: &str,
    sub: &str,
    query: &str,
    body: &Value,
) -> Response {
    let slice = settings::plugin(settings_path, ID);
    if (sub, method) == ("/pycharm-keymap", "GET") {
        return match blocking(pycharm::import).await {
            Ok(Ok(v)) => json_response(200, v),
            Ok(Err(e)) => json_response(404, json!({"error": e.to_string()})),
            Err(_) => json_response(500, json!({"error": "keymap import failed"})),
        };
    }
    // ruff needs no kernel: it works before a Jupyter server is set up
    match (sub, method) {
        ("/lint", "POST") => {
            return match cell_sources(body) {
                Ok(cells) => ruff_route(move || ruff::lint(&cells)).await,
                Err(e) => json_response(400, json!({"error": e.to_string()})),
            };
        }
        ("/format", "POST") => {
            let code = body["code"].as_str().unwrap_or("").to_owned();
            return ruff_route(move || ruff::format(&code).map(|code| json!({"code": code}))).await;
        }
        ("/optimize-imports", "POST") => {
            let index = body["index"].as_u64().unwrap_or(u64::MAX);
            return match cell_sources(body) {
                Ok(cells) => {
                    ruff_route(move || {
                        let index = usize::try_from(index)?;
                        ruff::optimize_imports(&cells, index).map(|code| json!({"code": code}))
                    })
                    .await
                }
                Err(e) => json_response(400, json!({"error": e.to_string()})),
            };
        }
        _ => {}
    }
    let server = match Server::from(&slice) {
        Ok(s) => s,
        Err(e) => return json_response(400, json!({"error": e.to_string()})),
    };
    let param = |key: &str| {
        reqwest::Url::parse(&format!("http://q.invalid/?{query}"))
            .ok()
            .and_then(|u| {
                u.query_pairs()
                    .find(|(k, _)| k == key)
                    .map(|(_, v)| v.into_owned())
            })
            .unwrap_or_default()
    };
    match (sub, method) {
        ("/kernels", "GET") => kernels(&server)
            .await
            .map_or_else(|e| failed(&e), |v| json_response(200, v)),
        ("/kernels", "POST") => {
            let mut req = json!({});
            if let Some(name) = body["name"].as_str().filter(|n| !n.is_empty()) {
                if !name.chars().all(spec_char) {
                    return json_response(400, json!({"error": "bad kernel spec name"}));
                }
                req["name"] = json!(name);
            }
            match server.post("/api/kernels", Some(req)).await {
                Ok(k) => json_response(200, json!({"id": k["id"], "name": k["name"]})),
                Err(e) => failed(&e),
            }
        }
        ("/kernelspecs", "GET") => kernelspecs(&server)
            .await
            .map_or_else(|e| failed(&e), |v| json_response(200, v)),
        ("/project-kernel", "POST") => {
            // the spec is a file Jupyter reads: only a server on this machine sees it
            if !server.local() {
                return json_response(
                    400,
                    json!({"error": "project kernels need a Jupyter server on this machine"}),
                );
            }
            let start = body["start"] != false;
            let cfg = body.clone();
            let name = match blocking(move || install_project_spec(&cfg)).await {
                Ok(Ok(n)) => n,
                Ok(Err(e)) => return json_response(400, json!({"error": e.to_string()})),
                Err(_) => return json_response(500, json!({"error": "install failed"})),
            };
            if !start {
                return json_response(200, json!({"spec": name}));
            }
            match server
                .post("/api/kernels", Some(json!({"name": name})))
                .await
            {
                Ok(k) => {
                    json_response(200, json!({"id": k["id"], "name": k["name"], "spec": name}))
                }
                Err(e) => failed(&e),
            }
        }
        ("/project", "GET") => {
            let path = param("path");
            match blocking(move || uv::project_info(path.trim())).await {
                Ok(Ok(v)) => json_response(200, v),
                Ok(Err(e)) => json_response(400, json!({"error": e.to_string()})),
                Err(_) => json_response(500, json!({"error": "read failed"})),
            }
        }
        ("/pythons", "GET") => {
            let Some(uv) = on_path("uv") else {
                return json_response(400, json!({"error": "uv not found on PATH"}));
            };
            match blocking(move || uv::pythons(&uv)).await {
                Ok(Ok(v)) => json_response(200, v),
                Ok(Err(e)) => failed(&e),
                Err(_) => json_response(500, json!({"error": "uv failed"})),
            }
        }
        ("/pypi", "GET") => uv::pypi(param("name").trim())
            .await
            .map_or_else(|e| failed(&e), |v| json_response(200, v)),
        ("/project-kernel/remove", "POST") => {
            let name = body["name"].as_str().unwrap_or("").to_owned();
            match blocking(move || remove_project_spec(&name)).await {
                Ok(Ok(())) => json_response(200, json!({"ok": true})),
                Ok(Err(e)) => json_response(400, json!({"error": e.to_string()})),
                Err(_) => json_response(500, json!({"error": "remove failed"})),
            }
        }
        ("/restart", "POST") => {
            let Some(id) = kernel_id(body) else {
                return json_response(400, json!({"error": "kernel required"}));
            };
            restart(&server, id)
                .await
                .map_or_else(|e| failed(&e), |v| json_response(200, v))
        }
        ("/interrupt" | "/shutdown", "POST") => {
            let Some(id) = kernel_id(body) else {
                return json_response(400, json!({"error": "kernel required"}));
            };
            let done = if sub == "/shutdown" {
                server.delete(&format!("/api/kernels/{id}")).await
            } else {
                server
                    .post(&format!("/api/kernels/{id}{sub}"), None)
                    .await
                    .map(drop)
            };
            match done {
                Ok(()) => json_response(200, json!({"ok": true})),
                Err(e) => failed(&e),
            }
        }
        // what the kernel knows: never starts one, a cell run does that
        ("/complete" | "/inspect" | "/variables" | "/modules", "POST") => {
            let Some(kernel) = kernel_id(body) else {
                return json_response(400, json!({"error": "kernel required"}));
            };
            let code = body["code"].as_str().unwrap_or("");
            let cursor = body["cursor"].as_u64().unwrap_or(0);
            let done = match sub {
                "/complete" => introspect::complete(&server, kernel, code, cursor).await,
                "/inspect" => introspect::inspect(&server, kernel, code, cursor).await,
                "/variables" => introspect::variables(&server, kernel).await,
                _ => match introspect::module_names(&body["names"]) {
                    Ok(names) => introspect::missing_modules(&server, kernel, &names).await,
                    Err(e) => return json_response(400, json!({"error": e.to_string()})),
                },
            };
            done.map_or_else(|e| failed(&e), |v| json_response(200, v))
        }
        ("/notebook", "GET") => {
            let path = param("path");
            if path.is_empty() {
                return json_response(400, json!({"error": "path required"}));
            }
            notebook(&server, &path)
                .await
                .map_or_else(|e| failed(&e), |v| json_response(200, v))
        }
        _ => json_response(404, json!({"error": "not found"})),
    }
}

pub struct NotebookCells;
pub static PLUGIN: NotebookCells = NotebookCells;

impl Plugin for NotebookCells {
    fn id(&self) -> &'static str {
        ID
    }
    fn label(&self) -> &'static str {
        "Notebook cells"
    }
    fn glyph(&self) -> &'static str {
        "▶"
    }
    fn description(&self) -> &'static str {
        "Run Python cells of a page on a Jupyter kernel."
    }
    fn version(&self) -> Option<(&'static str, &'static str)> {
        Some((VERSION, REPO))
    }
    fn page_icon(&self) -> Option<(&'static str, &'static str)> {
        Some(("code", JUPYTER_ICON))
    }
    fn sanitize(&self, raw: &Value, _current: &Value) -> Value {
        sanitize(raw)
    }
    fn settings_view(&self, slice: &Value) -> Value {
        settings_view(slice)
    }
    fn start(&'static self, native: Native) -> Option<tokio::task::JoinHandle<()>> {
        Some(managed::run(native))
    }
    fn on_enabled(&'static self, _native: &Native) {
        managed::wake();
    }
    fn stop(&'static self) {
        managed::stop();
    }
    fn route(
        &'static self,
        native: Native,
        sub: String,
        req: axum::http::Request<Body>,
    ) -> RouteFuture {
        Box::pin(async move {
            if sub == "/execute" {
                return execute(native.settings, req).await;
            }
            let method = req.method().to_string();
            let query = req.uri().query().unwrap_or("").to_owned();
            let Ok(bytes) = axum::body::to_bytes(req.into_body(), usize::MAX).await else {
                return json_response(500, json!({"error":"body unavailable"}));
            };
            let body = serde_json::from_slice::<Value>(&bytes).unwrap_or_else(|_| json!({}));
            handle(&native.settings, &method, &sub, &query, &body).await
        })
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    /// A test's own folder, removed with it.
    pub(super) struct Scratch(PathBuf);
    impl Scratch {
        pub(super) fn new() -> Self {
            let dir = std::env::temp_dir().join(format!("notebook-cells-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir(&dir).unwrap();
            Self(dir)
        }
    }
    impl std::ops::Deref for Scratch {
        type Target = Path;
        fn deref(&self) -> &Path {
            &self.0
        }
    }
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn sanitize_keeps_only_url_token_and_enabled() {
        let out = sanitize(
            &json!({"serverUrl": " http://127.0.0.1:8890/ ", "token": " ", "enabled": true, "x": 1}),
        );
        assert_eq!(
            out,
            json!({"enabled": true, "serverUrl": "http://127.0.0.1:8890"})
        );
        assert_eq!(sanitize(&json!({"serverUrl": "ftp://x"})), json!({}));
        assert_eq!(sanitize(&json!({"token": "abc"})), json!({"token": "abc"}));
    }

    #[test]
    fn settings_view_never_echoes_the_token() {
        let view = settings_view(&json!({"token": "secret", "serverUrl": "http://h"}));
        assert_eq!(
            view,
            json!({"enabled": false, "serverUrl": "http://h", "hasToken": true, "keymap": null, "managed": null})
        );
    }

    #[test]
    fn keymap_is_bounded_and_resettable() {
        let out = sanitize(
            &json!({"keymap": {"name": "Custom", "actions": {"A": ["ctrl d", "", 5], "B": []}}}),
        );
        assert_eq!(out["keymap"]["name"], "Custom");
        assert_eq!(out["keymap"]["actions"], json!({"A": ["ctrl d"]}));
        assert_eq!(sanitize(&json!({"keymap": null})), json!({"keymap": null}));
        assert!(
            sanitize(&json!({"keymap": {"actions": {}}}))
                .get("keymap")
                .is_none()
        );
    }

    #[test]
    fn project_kernels_only_for_a_local_server() {
        let at = |url: &str| {
            Server {
                url: url.into(),
                token: String::new(),
            }
            .local()
        };
        assert!(at("http://127.0.0.1:8891") && at("http://localhost") && at("http://[::1]:8888"));
        assert!(
            !at("http://127.0.0.1.evil.com:80")
                && !at("https://jupyter.example.com")
                && !at("http://localhostx:1")
        );
    }

    #[test]
    fn project_spec_runs_the_folder_with_uv_and_the_extras() {
        let cfg = ProjectKernel {
            dir: "/w/OKR grille".into(),
            python: Some("3.13".into()),
            packages: vec!["polars>=1.0".into()],
            env: [("PGHOST".to_owned(), json!("localhost"))]
                .into_iter()
                .collect(),
            ..Default::default()
        };
        let (name, spec) = project_spec(&cfg, Path::new("/bin/uv"));
        assert_eq!(name, "trame-okr-grille");
        let argv: Vec<&str> = spec["argv"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(Value::as_str)
            .collect();
        assert_eq!(
            argv[..10],
            [
                "/bin/uv",
                "run",
                "--directory",
                "/w/OKR grille",
                "--python",
                "3.13",
                "--with",
                "ipykernel",
                "--with",
                "polars>=1.0"
            ]
        );
        assert_eq!(spec["display_name"], "OKR grille (uv)");
        assert_eq!(spec["env"]["PGHOST"], "localhost");
        assert_eq!(spec["metadata"]["trame"]["python"], "3.13");
    }

    #[test]
    fn project_settings_are_validated() {
        let dir = Scratch::new();
        std::fs::write(dir.join("pyproject.toml"), "[project]\nname='x'\n").unwrap();
        let path = dir.to_string_lossy().into_owned();
        let ok = parse_project(&json!({"path": path, "packages": ["pandas", " "], "env": {"A_1": "x"}, "python": "3.12"})).unwrap();
        assert_eq!((ok.packages, ok.env.len()), (vec!["pandas".to_owned()], 1));
        for (body, why) in [
            (json!({"path": "rel/dir"}), "absolute"),
            (json!({"path": "/"}), "pyproject"),
            (
                json!({"path": path, "packages": ["--index-url=http://x"]}),
                "package",
            ),
            (json!({"path": path, "packages": ["a b"]}), "package"),
            (json!({"path": path, "python": "3.12 --x"}), "python"),
            (json!({"path": path, "env": {"1BAD": "x"}}), "environment"),
        ] {
            let err = parse_project(&body).unwrap_err().to_string();
            assert!(err.contains(why), "{body}: {err}");
        }
    }

    #[test]
    fn only_project_specs_can_be_removed() {
        for name in ["python3", "trame-../x", "trame-x/y"] {
            assert!(remove_project_spec(name).is_err(), "{name}");
        }
    }

    #[test]
    fn ws_url_follows_the_http_scheme() {
        let s = Server {
            url: "https://h:1".into(),
            token: String::new(),
        };
        assert_eq!(
            s.ws("/api/kernels/k/channels"),
            "wss://h:1/api/kernels/k/channels"
        );
        let s = Server {
            url: "http://127.0.0.1:8890".into(),
            token: String::new(),
        };
        assert_eq!(s.ws("/x"), "ws://127.0.0.1:8890/x");
    }
}
