//! The models a commander can ask, all on Vertex AI.
//!
//! Gemini, Claude and Vertex's pay-per-call partner models (`DeepSeek`, Qwen
//! and the rest) are all reached through the GCP project's own credentials
//! and billed to it: a service account's on Cloud Run, the developer's
//! application-default credentials locally. They differ in request shape
//! (`generateContent`, the Anthropic Messages API, and the OpenAI-style chat
//! completions endpoint Vertex serves partner models through), in which region
//! serves them, and in how the forced tool call comes back. All are asked the
//! same thing: here is the situation, call `plan_round`.

// Existing code, not yet checked against docs/code_review_guide.md.
#![expect(clippy::wildcard_enum_match_arm, clippy::unreachable)]

use std::sync::{PoisonError, RwLock};
use std::time::Duration;

use callisto::google_access_token;
use google_cloud_auth::credentials::{AccessTokenCredentials, Builder as CredentialsBuilder};
use serde_json::{json, Value};
use tracing::warn;

use crate::decision::{self, TeamDecision};

/// Which publisher's model.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Family {
  Gemini,
  Claude,
  /// A partner model Vertex serves as a model (pay per call) through its
  /// OpenAI-compatible chat completions endpoint: `DeepSeek`, Qwen, GLM and
  /// the like. Named by publisher and model, `deepseek-ai/deepseek-v4.1-flash-maas`.
  Maas,
  /// Claude through Anthropic's own API, on an Anthropic API key, for when
  /// the Vertex quota for Claude is not there.
  Anthropic,
}

/// A model, named as `gemini:<model>`, `claude:<model>` or
/// `maas:<publisher>/<model>`; `gemini`, `claude` and `deepseek` alone pick
/// the defaults.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelSpec {
  pub family: Family,
  pub model: String,
  /// Thinking, for a Claude model through Anthropic's API, as an effort
  /// level: `haiku+think` for medium, `haiku+thinklow` or `haiku+thinkhigh`.
  pub thinking: Option<String>,
}

/// The effort `+think` alone asks for.
pub const DEFAULT_THINKING: &str = "medium";

/// The cheap, fast tier of each, for the harness's hundreds of games.
pub const DEFAULT_GEMINI: &str = "gemini-3.8-flash";
pub const DEFAULT_CLAUDE: &str = "claude-sonnet-5-5";
pub const DEFAULT_DEEPSEEK: &str = "deepseek-ai/deepseek-v4.1-flash-maas";
pub const DEFAULT_HAIKU: &str = "claude-haiku-5-5";

impl ModelSpec {
  /// `None` if the name is not a model's.
  #[must_use]
  pub fn parse(name: &str) -> Option<Self> {
    // `model@prompt-file` names the model and, separately, the system prompt
    // it is given (see `llm::system_for`); the model is the part before.
    let name = name.split_once('@').map_or(name, |(model, _)| model);
    let (name, thinking) = match name.split_once("+think") {
      Some((model, "")) => (model, Some(DEFAULT_THINKING.to_string())),
      Some((model, effort @ ("low" | "medium" | "high"))) => (model, Some(effort.to_string())),
      Some(_) => return None,
      None => (name, None),
    };
    let (family, model) = name.split_once(':').unwrap_or((name, ""));
    let (family, default) = match family {
      "gemini" => (Family::Gemini, DEFAULT_GEMINI),
      "claude" => (Family::Claude, DEFAULT_CLAUDE),
      "maas" | "deepseek" => (Family::Maas, DEFAULT_DEEPSEEK),
      "anthropic" | "haiku" => (Family::Anthropic, DEFAULT_HAIKU),
      _ => return None,
    };
    Some(ModelSpec {
      family,
      model: if model.is_empty() { default } else { model }.to_string(),
      thinking,
    })
  }

  /// The name `parse` reads back.
  #[must_use]
  pub fn name(&self) -> String {
    let family = match self.family {
      Family::Gemini => "gemini",
      Family::Claude => "claude",
      Family::Maas => "maas",
      Family::Anthropic => "anthropic",
    };
    let thinking = self
      .thinking
      .as_ref()
      .map_or_else(String::new, |effort| format!("+think{effort}"));
    format!("{family}:{}{thinking}", self.model)
  }
}

impl std::fmt::Display for ModelSpec {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.write_str(&self.name())
  }
}

/// What a model costs on Vertex, in US dollars per million tokens: input,
/// cached input, and output (thinking included). Only models whose price we
/// have confirmed; for the rest a call's cost is not estimated.
#[must_use]
pub fn price(spec: &ModelSpec) -> Option<(f64, f64, f64)> {
  match spec.model.as_str() {
    "gemini-3.8-flash" => Some((0.75, 0.075, 3.75)),
    // Published rates for Flash-Lite; cached input assumed at a tenth, as for
    // Flash.
    "gemini-3.5-flash-lite" => Some((0.30, 0.03, 2.50)),
    // As listed for Vertex; no cached rate, so repeated input is full price.
    "deepseek-ai/deepseek-v4.1-flash-maas" => Some((0.30, 0.30, 1.20)),
    // Anthropic's published rates; the same on Vertex.
    "claude-haiku-5-5" => Some((0.10, 0.01, 0.50)),
    "claude-sonnet-5-5" => Some((2.00, 0.10, 10.00)),
    "claude-opus-5-5" => Some((4.00, 0.20, 20.00)),
    _ => None,
  }
}

impl Reply {
  /// What this call cost, in US dollars, if the model's price is known.
  #[must_use]
  pub fn cost(&self, spec: &ModelSpec) -> Option<f64> {
    #[allow(clippy::cast_precision_loss)]
    price(spec).map(|(input, cached, output)| {
      let fresh = self.input_tokens.saturating_sub(self.cached_tokens) as f64;
      (fresh * input + self.cached_tokens as f64 * cached + self.output_tokens as f64 * output) / 1_000_000.0
    })
  }
}

/// Why a call produced no decision.
#[derive(Debug)]
pub enum Error {
  /// No credential, or the request never got an answer.
  Transport(String),
  /// The endpoint answered with an error status.
  Refused { status: u16, body: String },
  /// The model answered, but not with a decision we could read.
  BadReply { why: String, raw: String },
}

impl std::fmt::Display for Error {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    match self {
      Error::Transport(why) => write!(f, "could not reach the model: {why}"),
      Error::Refused { status, body } => write!(f, "the model endpoint refused ({status}): {body}"),
      Error::BadReply { why, raw } => write!(f, "could not read the model's answer ({why}): {raw}"),
    }
  }
}

impl std::error::Error for Error {}

/// What came back from one call.
#[derive(Debug, Clone)]
pub struct Reply {
  pub decision: TeamDecision,
  /// The tool call's arguments, as the model sent them.
  pub raw: String,
  pub input_tokens: u64,
  pub cached_tokens: u64,
  pub output_tokens: u64,
}

/// A tool the model must answer by calling: its name, what it is for, and
/// its parameters as JSON Schema.
#[derive(Debug, Clone)]
pub struct Tool {
  pub name: &'static str,
  pub description: &'static str,
  pub schema: Value,
}

impl Tool {
  /// The per-round decision the model commander answers with.
  #[must_use]
  pub fn plan_round() -> Self {
    Tool {
      name: decision::TOOL_NAME,
      description: decision::TOOL_DESCRIPTION,
      schema: decision::schema(),
    }
  }
}

/// What came back from one call of a tool: its arguments as the model sent
/// them, and what the call used.
#[derive(Debug, Clone)]
pub struct Call {
  pub args: Value,
  pub input_tokens: u64,
  pub cached_tokens: u64,
  pub output_tokens: u64,
}

impl Call {
  /// What this call cost, in US dollars, if the model's price is known.
  #[must_use]
  pub fn cost(&self, spec: &ModelSpec) -> Option<f64> {
    #[allow(clippy::cast_precision_loss)]
    price(spec).map(|(input, cached, output)| {
      let fresh = self.input_tokens.saturating_sub(self.cached_tokens) as f64;
      (fresh * input + self.cached_tokens as f64 * cached + self.output_tokens as f64 * output) / 1_000_000.0
    })
  }

  /// The arguments read as a round's decision.
  fn into_reply(self) -> Result<Reply, Error> {
    Ok(Reply {
      decision: serde_json::from_value(self.args.clone()).map_err(|e| bad(&e.to_string(), &self.args))?,
      raw: self.args.to_string(),
      input_tokens: self.input_tokens,
      cached_tokens: self.cached_tokens,
      output_tokens: self.output_tokens,
    })
  }
}

/// A connection to Vertex AI for one project and region.
pub struct Vertex {
  client: reqwest::Client,
  /// The lock is only held to copy or replace them.
  credentials: RwLock<AccessTokenCredentials>,
  project: String,
  region: String,
  /// Gemini's explicit caches of the fixed part of the prompt, by model and
  /// a hash of the prompt, so two prompts on one model never share one:
  /// the cache's resource name and when to stop trusting it.
  caches: tokio::sync::Mutex<std::collections::HashMap<String, (String, std::time::Instant)>>,
  /// An Anthropic API key and workspace, if one is configured, for Claude
  /// through Anthropic's own API. Never logged.
  anthropic: Option<AnthropicKey>,
}

/// An Anthropic API key, and the workspace a key not scoped to one must name.
struct AnthropicKey {
  key: String,
  workspace: Option<String>,
}

/// A setting from the environment: the variable itself, or the contents of
/// the file named by the same variable with `_FILE` after it, trimmed. The
/// file keeps a key out of the shell's history and the process listing.
fn setting(name: &str) -> Option<String> {
  std::env::var(name)
    .ok()
    .or_else(|| {
      std::env::var(format!("{name}_FILE"))
        .ok()
        .and_then(|path| std::fs::read_to_string(path).ok())
    })
    .map(|value| value.trim().to_string())
    .filter(|value| !value.is_empty())
}

/// How a request proves who is asking.
#[derive(Clone, Copy)]
enum Auth {
  /// The GCP project's credentials, for anything on Vertex.
  Google,
  /// The Anthropic API key.
  Anthropic,
}

/// How long a cache lives, and how long we use it before making a new one.
const CACHE_TTL: Duration = Duration::from_hours(1);
const CACHE_TRUSTED: Duration = Duration::from_mins(55);
/// How long a prompt refused a cache goes without asking again.
const REFUSED_CACHE: Duration = Duration::from_hours(24);

const SCOPE: &str = "https://www.googleapis.com/auth/cloud-platform";
const ATTEMPTS: u32 = 3;

/// Find the application-default credentials.
///
/// # Returns
/// Credentials for Vertex AI. They haven't been checked with Google yet.
///
/// # Errors
/// Returns an error if there are none, or they can't be read.
fn google_credentials() -> Result<AccessTokenCredentials, Error> {
  CredentialsBuilder::default()
    .with_scopes([SCOPE])
    .build_access_token_credentials()
    .map_err(|e| Error::Transport(format!("no Google credentials: {e}")))
}

impl Vertex {
  /// Connect with the application-default credentials.
  ///
  /// # Arguments
  /// * `project` - The GCP project the calls are billed to.
  /// * `region` - The Vertex AI region to ask, or `global`.
  ///
  /// # Errors
  /// Returns an error if there are no usable credentials, or no project.
  pub async fn new(project: Option<&str>, region: &str) -> Result<Self, Error> {
    let project = project
      .ok_or_else(|| Error::Transport("no GCP project: set GOOGLE_CLOUD_PROJECT".to_string()))?
      .to_string();
    let credentials = google_credentials()?;
    // Building the credentials does not check them. Fetching a token does, so
    // that bad ones show at startup rather than in a game.
    google_access_token(&credentials)
      .await
      .map_err(|e| Error::Transport(format!("no Google credentials: {e}")))?;
    // A round's answer normally takes 4 to 10 seconds. Now and then a
    // request stalls -- most often on a pooled connection the far end has
    // quietly dropped -- and the whole side waits on it, so give up on one
    // after 40 seconds and retry on a fresh connection, rather than after two
    // minutes. Idle connections are let go after 20 seconds for the same
    // reason: a round between AI turns can be longer than the far end keeps
    // them. HTTP/1.1 is what makes the retry use a fresh connection: over
    // HTTP/2, a stalled connection stays in the pool and every side's calls
    // share it.
    let client = reqwest::Client::builder()
      .http1_only()
      .connect_timeout(Duration::from_secs(10))
      .timeout(Duration::from_secs(40))
      .pool_idle_timeout(Duration::from_secs(20))
      .build()
      .map_err(|e| Error::Transport(e.to_string()))?;
    Ok(Vertex {
      client,
      credentials: RwLock::new(credentials),
      project,
      region: region.to_string(),
      caches: tokio::sync::Mutex::new(std::collections::HashMap::new()),
      anthropic: setting("ANTHROPIC_API_KEY").map(|key| AnthropicKey {
        key,
        workspace: setting("ANTHROPIC_WORKSPACE_ID"),
      }),
    })
  }

  #[must_use]
  pub fn project(&self) -> &str {
    &self.project
  }

  fn endpoint(&self, publisher: &str, model: &str, method: &str) -> String {
    let host = if self.region == "global" {
      "aiplatform.googleapis.com".to_string()
    } else {
      format!("{}-aiplatform.googleapis.com", self.region)
    };
    format!(
      "https://{host}/v1/projects/{}/locations/{}/publishers/{publisher}/models/{model}:{method}",
      self.project, self.region
    )
  }

  /// Ask `model` for this round's decision.
  ///
  /// # Errors
  /// Returns an error if the call fails after retries, or the answer is not a
  /// decision.
  pub async fn plan_round(&self, spec: &ModelSpec, system: &str, situation: &str) -> Result<Reply, Error> {
    self.call(spec, system, situation, &Tool::plan_round()).await?.into_reply()
  }

  /// Ask `model` to answer `situation` by calling `tool`.
  ///
  /// # Errors
  /// Returns an error if the call fails after retries, or the answer is not
  /// a call of the tool.
  pub async fn call(&self, spec: &ModelSpec, system: &str, situation: &str, tool: &Tool) -> Result<Call, Error> {
    match spec.family {
      Family::Gemini => self.gemini_round(&spec.model, system, situation, tool).await,
      Family::Claude => {
        let url = self.endpoint("anthropic", &spec.model, "rawPredict");
        claude_reply(&self.post(&url, &claude_request(system, situation, tool)).await?, tool.name)
      }
      Family::Maas => {
        let url = self.chat_completions();
        maas_reply(
          &self.post(&url, &maas_request(&spec.model, system, situation, tool)).await?,
          tool.name,
        )
      }
      Family::Anthropic => {
        let mut request = claude_request(system, situation, tool);
        request["model"] = json!(spec.model);
        if let Some(fields) = request.as_object_mut() {
          fields.remove("anthropic_version");
        }
        if let Some(effort) = &spec.thinking {
          // Thinking cannot be had with a forced tool call, so the tool is
          // offered, not forced, and the model told to use it; an answer
          // without the call fails as any unreadable answer does. Claude 5.5
          // thinks adaptively, at an effort, rather than to a token budget.
          request["thinking"] = json!({"type": "adaptive"});
          // Thinking comes out of the same allowance as the answer; at 8,192
          // a long think now and then used it all and never reached the call.
          request["max_tokens"] = json!(16_384);
          request["output_config"] = json!({"effort": effort});
          request["tool_choice"] = json!({"type": "auto"});
          request["messages"][0]["content"] = json!(format!(
            "{situation}\n\nThink it through, then answer by calling `{}`.",
            tool.name
          ));
        }
        claude_reply(
          &self
            .post_as(Auth::Anthropic, "https://api.anthropic.com/v1/messages", &request)
            .await?,
          tool.name,
        )
      }
    }
  }

  /// Vertex's OpenAI-compatible endpoint, which serves the partner models.
  fn chat_completions(&self) -> String {
    let host = if self.region == "global" {
      "aiplatform.googleapis.com".to_string()
    } else {
      format!("{}-aiplatform.googleapis.com", self.region)
    };
    format!(
      "https://{host}/v1/projects/{}/locations/{}/endpoints/openapi/chat/completions",
      self.project, self.region
    )
  }

  /// A Gemini round, through an explicit cache of the system prompt and tool
  /// when there is one: those tokens are billed at a fraction of the rate.
  /// If the cache cannot be made, or has vanished, the round goes without.
  async fn gemini_round(&self, model: &str, system: &str, situation: &str, tool: &Tool) -> Result<Call, Error> {
    let url = self.endpoint("google", model, "generateContent");
    if let Some(cache) = self.gemini_cache(model, system, tool).await {
      match self.post(&url, &gemini_cached_request(&cache, model, situation)).await {
        Ok(answer) => return gemini_reply(&answer, tool.name),
        Err(Error::Refused { status, body }) if status == 400 || status == 404 || status == 403 => {
          warn!("(provider) The prompt cache was refused ({status}); going without it this round: {body}");
          self.caches.lock().await.remove(&cache_key(model, system, tool));
        }
        Err(e) => return Err(e),
      }
    }
    gemini_reply(
      &self.post(&url, &gemini_request(system, situation, model, tool)).await?,
      tool.name,
    )
  }

  /// The cache for this model, made if there is none or it is about to lapse.
  async fn gemini_cache(&self, model: &str, system: &str, tool: &Tool) -> Option<String> {
    let key = cache_key(model, system, tool);
    let mut caches = self.caches.lock().await;
    if let Some((name, until)) = caches.get(&key) {
      if std::time::Instant::now() < *until {
        // An empty name: this prompt was refused a cache; do not ask again.
        return (!name.is_empty()).then(|| name.clone());
      }
    }
    let host = if self.region == "global" {
      "aiplatform.googleapis.com".to_string()
    } else {
      format!("{}-aiplatform.googleapis.com", self.region)
    };
    let url = format!(
      "https://{host}/v1/projects/{}/locations/{}/cachedContents",
      self.project, self.region
    );
    let mut body = gemini_fixed(system, tool);
    body["model"] = json!(format!(
      "projects/{}/locations/{}/publishers/google/models/{model}",
      self.project, self.region
    ));
    body["ttl"] = json!(format!("{}s", CACHE_TTL.as_secs()));
    match self.post(&url, &body).await {
      Ok(made) => {
        let name = made["name"].as_str()?.to_string();
        caches.insert(key, (name.clone(), std::time::Instant::now() + CACHE_TRUSTED));
        Some(name)
      }
      Err(e) => {
        warn!("(provider) Could not cache the prompt for {model}; sending it whole. {e}");
        // Refused -- too short to cache, say -- is not going to change:
        // stop asking for a day. A failure to connect is tried again.
        if matches!(e, Error::Refused { .. }) {
          caches.insert(key, (String::new(), std::time::Instant::now() + REFUSED_CACHE));
        }
        None
      }
    }
  }

  /// Post, retrying a few times on a rate limit, a server error, or a
  /// dropped connection.
  async fn post(&self, url: &str, body: &Value) -> Result<Value, Error> {
    self.post_as(Auth::Google, url, body).await
  }

  async fn post_as(&self, auth: Auth, url: &str, body: &Value) -> Result<Value, Error> {
    let mut wait = Duration::from_secs(2);
    for attempt in 1..=ATTEMPTS {
      match self.post_once(auth, url, body).await {
        Ok(answer) => return Ok(answer),
        Err(e) if attempt < ATTEMPTS && e.is_transient() => {
          warn!("(provider) {e}; retrying in {wait:?}.");
          tokio::time::sleep(wait).await;
          wait *= 2;
        }
        Err(e) => return Err(e),
      }
    }
    unreachable!("the loop returns on its last attempt")
  }

  /// A current access token for Vertex AI.
  ///
  /// Once a refresh is refused outright or gets no answer, the library's
  /// credentials never ask again. Such credentials are replaced by new ones,
  /// which do.
  ///
  /// # Returns
  /// The token, without the `Bearer` in front.
  ///
  /// # Errors
  /// Returns an error if Google gives out no token.
  async fn google_token(&self) -> Result<String, Error> {
    let no_token = |e| Error::Transport(format!("no access token: {e}"));
    let credentials = self.credentials.read().unwrap_or_else(PoisonError::into_inner).clone();
    match google_access_token(&credentials).await {
      Err(e) if e.needs_new_credentials() => warn!("Google didn't renew our token, so signing in again: {e}"),
      token => return token.map_err(no_token),
    }
    let credentials = google_credentials()?;
    let token = google_access_token(&credentials).await.map_err(no_token)?;
    *self.credentials.write().unwrap_or_else(PoisonError::into_inner) = credentials;
    Ok(token)
  }

  async fn post_once(&self, auth: Auth, url: &str, body: &Value) -> Result<Value, Error> {
    let request = match auth {
      Auth::Google => {
        let token = self.google_token().await?;
        self
          .client
          .post(url)
          .bearer_auth(token)
          .header("x-goog-user-project", &self.project)
      }
      Auth::Anthropic => {
        let anthropic = self.anthropic.as_ref().ok_or_else(|| {
          Error::Transport("no Anthropic API key: set ANTHROPIC_API_KEY or ANTHROPIC_API_KEY_FILE".to_string())
        })?;
        let request = self
          .client
          .post(url)
          .header("x-api-key", &anthropic.key)
          .header("anthropic-version", "2023-06-01");
        match &anthropic.workspace {
          Some(workspace) => request.header("anthropic-workspace-id", workspace),
          None => request,
        }
      }
    };
    // Partner models answer slowly now and then: give them longer before
    // giving up, and log how long every call takes.
    let limit = if url.contains("/endpoints/openapi/") {
      Duration::from_secs(150)
    } else {
      Duration::from_secs(40)
    };
    let started = std::time::Instant::now();
    let response = request
      .timeout(limit)
      .json(body)
      .send()
      .await
      .map_err(|e| Error::Transport(format!("{e} after {:.1}s", started.elapsed().as_secs_f64())))?;
    tracing::debug!("(provider) answered in {:.1}s", started.elapsed().as_secs_f64());
    let status = response.status().as_u16();
    if !response.status().is_success() {
      return Err(Error::Refused {
        status,
        body: response.text().await.unwrap_or_default(),
      });
    }
    response.json().await.map_err(|e| Error::BadReply {
      why: format!("not JSON: {e}"),
      raw: String::new(),
    })
  }
}

impl Error {
  /// Worth trying again: a rate limit, a server error, or the connection.
  #[must_use]
  pub fn is_transient(&self) -> bool {
    match self {
      Error::Transport(_) => true,
      Error::Refused { status, .. } => *status == 429 || *status >= 500,
      Error::BadReply { .. } => false,
    }
  }
}

/// Gemini's schema language is `OpenAPI`'s, with upper-case type names.
fn uppercase_types(schema: &mut Value) {
  match schema {
    Value::Object(map) => {
      if let Some(Value::String(kind)) = map.get_mut("type") {
        *kind = kind.to_uppercase();
      }
      for value in map.values_mut() {
        uppercase_types(value);
      }
    }
    Value::Array(items) => items.iter_mut().for_each(uppercase_types),
    _ => {}
  }
}

/// The fixed part of a Gemini request: the system prompt, the one tool, and
/// that it must be called. What the cache holds.
fn gemini_fixed(system: &str, tool: &Tool) -> Value {
  let mut schema = tool.schema.clone();
  uppercase_types(&mut schema);
  json!({
    "systemInstruction": {"parts": [{"text": system}]},
    "tools": [{"functionDeclarations": [{
      "name": tool.name,
      "description": tool.description,
      "parameters": schema
    }]}],
    "toolConfig": {"functionCallingConfig": {"mode": "ANY", "allowedFunctionNames": [tool.name]}}
  })
}

/// How much the model may think. Thinking is billed as output, and a round's
/// decision does not need much: Gemini 3 takes a level, 2.5 a token budget.
fn gemini_generation(model: &str) -> Value {
  let thinking = if model.starts_with("gemini-2") {
    json!({"thinkingBudget": 2048})
  } else {
    json!({"thinkingLevel": "LOW"})
  };
  json!({"temperature": 0.3, "maxOutputTokens": 32768, "thinkingConfig": thinking})
}

fn gemini_request(system: &str, situation: &str, model: &str, tool: &Tool) -> Value {
  let mut body = gemini_fixed(system, tool);
  body["contents"] = json!([{"role": "user", "parts": [{"text": situation}]}]);
  body["generationConfig"] = gemini_generation(model);
  body
}

fn gemini_cached_request(cache: &str, model: &str, situation: &str) -> Value {
  json!({
    "cachedContent": cache,
    "contents": [{"role": "user", "parts": [{"text": situation}]}],
    "generationConfig": gemini_generation(model)
  })
}

fn gemini_reply(answer: &Value, tool: &str) -> Result<Call, Error> {
  let usage = &answer["usageMetadata"];
  let parts = answer["candidates"][0]["content"]["parts"]
    .as_array()
    .ok_or_else(|| bad("no candidate content", answer))?;
  let args = parts
    .iter()
    .find_map(|part| part.get("functionCall"))
    .filter(|call| call["name"] == tool)
    .map(|call| call["args"].clone())
    .ok_or_else(|| bad(&format!("no {tool} call"), answer))?;
  Ok(Call {
    args,
    input_tokens: usage["promptTokenCount"].as_u64().unwrap_or(0),
    cached_tokens: usage["cachedContentTokenCount"].as_u64().unwrap_or(0),
    // Thinking is billed as output, so it is counted as output.
    output_tokens: usage["candidatesTokenCount"].as_u64().unwrap_or(0)
      + usage["thoughtsTokenCount"].as_u64().unwrap_or(0),
  })
}

fn claude_request(system: &str, situation: &str, tool: &Tool) -> Value {
  json!({
    "anthropic_version": "vertex-2023-10-16",
    "max_tokens": 8192,
    // No temperature: Claude 5.5 models refuse one ("deprecated for this
    // model").
    // The fixed part is cached; the situation is not.
    "system": [{"type": "text", "text": system, "cache_control": {"type": "ephemeral"}}],
    "messages": [{"role": "user", "content": situation}],
    "tools": [{
      "name": tool.name,
      "description": tool.description,
      "input_schema": tool.schema
    }],
    "tool_choice": {"type": "tool", "name": tool.name}
  })
}

fn claude_reply(answer: &Value, tool: &str) -> Result<Call, Error> {
  let usage = &answer["usage"];
  let content = answer["content"].as_array().ok_or_else(|| bad("no content", answer))?;
  let input = content
    .iter()
    .find(|block| block["type"] == "tool_use" && block["name"] == tool)
    .map(|block| block["input"].clone())
    .ok_or_else(|| bad(&format!("no {tool} call"), answer))?;
  Ok(Call {
    args: input,
    // Anthropic counts cache reads and writes apart from `input_tokens`;
    // input here is all of it, of which `cached_tokens` were read from cache.
    input_tokens: usage["input_tokens"].as_u64().unwrap_or(0)
      + usage["cache_read_input_tokens"].as_u64().unwrap_or(0)
      + usage["cache_creation_input_tokens"].as_u64().unwrap_or(0),
    cached_tokens: usage["cache_read_input_tokens"].as_u64().unwrap_or(0),
    output_tokens: usage["output_tokens"].as_u64().unwrap_or(0),
  })
}

fn maas_request(model: &str, system: &str, situation: &str, tool: &Tool) -> Value {
  json!({
    "model": model,
    "max_tokens": 8192,
    "temperature": 0.3,
    "messages": [
      {"role": "system", "content": system},
      {"role": "user", "content": situation}
    ],
    "tools": [{
      "type": "function",
      "function": {
        "name": tool.name,
        "description": tool.description,
        "parameters": tool.schema
      }
    }],
    "tool_choice": {"type": "function", "function": {"name": tool.name}}
  })
}

fn maas_reply(answer: &Value, tool: &str) -> Result<Call, Error> {
  let usage = &answer["usage"];
  let arguments = answer["choices"][0]["message"]["tool_calls"]
    .as_array()
    .and_then(|calls| calls.iter().find(|call| call["function"]["name"] == tool))
    .and_then(|call| call["function"]["arguments"].as_str())
    .ok_or_else(|| bad(&format!("no {tool} call"), answer))?;
  let input: Value = serde_json::from_str(arguments).map_err(|e| bad(&e.to_string(), answer))?;
  Ok(Call {
    args: input,
    input_tokens: usage["prompt_tokens"].as_u64().unwrap_or(0),
    cached_tokens: usage["prompt_tokens_details"]["cached_tokens"].as_u64().unwrap_or(0),
    // Reasoning, where a model reports it, is part of the completion.
    output_tokens: usage["completion_tokens"].as_u64().unwrap_or(0),
  })
}

/// What a Gemini cache is kept under: the model and the prompt it holds.
fn cache_key(model: &str, system: &str, tool: &Tool) -> String {
  use std::hash::{Hash, Hasher};
  let mut hasher = std::collections::hash_map::DefaultHasher::new();
  system.hash(&mut hasher);
  tool.name.hash(&mut hasher);
  format!("{model}#{:016x}", hasher.finish())
}

fn bad(why: &str, raw: &Value) -> Error {
  Error::BadReply {
    why: why.to_string(),
    raw: raw.to_string(),
  }
}

/// Read a provider's answer without a network: for tests, and for replaying
/// recorded calls.
///
/// # Errors
/// Returns an error if the answer is not a decision.
pub fn parse_reply(family: Family, answer: &Value) -> Result<Reply, Error> {
  match family {
    Family::Gemini => gemini_reply(answer, decision::TOOL_NAME),
    // Anthropic's own API answers in the same shape as Claude on Vertex.
    Family::Claude | Family::Anthropic => claude_reply(answer, decision::TOOL_NAME),
    Family::Maas => maas_reply(answer, decision::TOOL_NAME),
  }
  .and_then(Call::into_reply)
}
