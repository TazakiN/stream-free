//! Forgiving data models shared by the API client, store, feeder and UI.
//!
//! The IDLIX API mixes strings and numbers for ids / ratings and wraps items
//! differently per endpoint. Everything here is `#[serde(default)]` and uses
//! flexible deserializers so a schema tweak never crashes the app.

use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

// ---------------------------------------------------------------------------
// flexible value helpers
// ---------------------------------------------------------------------------

fn value_to_string(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        Value::Bool(b) => b.to_string(),
        Value::Array(items) => items
            .iter()
            .map(|it| match it {
                Value::String(s) => s.clone(),
                Value::Object(o) => o
                    .get("name")
                    .or_else(|| o.get("title"))
                    .and_then(|x| x.as_str())
                    .unwrap_or("")
                    .to_string(),
                other => value_to_string(other),
            })
            .filter(|s| !s.trim().is_empty())
            .collect::<Vec<_>>()
            .join(", "),
        Value::Object(o) => o
            .get("name")
            .or_else(|| o.get("title"))
            .map(value_to_string)
            .unwrap_or_default(),
        Value::Null => String::new(),
    }
}

fn value_to_i64(v: &Value) -> Option<i64> {
    match v {
        Value::Number(n) => n
            .as_i64()
            .or_else(|| n.as_f64().map(|f| f as i64)),
        Value::String(s) => {
            let t = s.trim();
            if t.is_empty() {
                None
            } else {
                t.parse::<i64>()
                    .ok()
                    .or_else(|| t.parse::<f64>().ok().map(|f| f as i64))
            }
        }
        Value::Bool(b) => Some(if *b { 1 } else { 0 }),
        _ => None,
    }
}

fn value_to_f64(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse::<f64>().ok(),
        Value::Bool(b) => Some(if *b { 1.0 } else { 0.0 }),
        _ => None,
    }
}

/// Truthiness used for boolean settings (mirrors Python's string test).
pub fn truthy(v: &Value) -> bool {
    match v {
        Value::Bool(b) => *b,
        Value::Null => false,
        Value::Number(n) => n.as_f64().map(|f| f != 0.0).unwrap_or(false),
        Value::String(s) => !matches!(
            s.trim().to_ascii_lowercase().as_str(),
            "0" | "false" | "no" | "off" | ""
        ),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}

pub fn de_string_flex<'de, D>(d: D) -> Result<String, D::Error>
where
    D: Deserializer<'de>,
{
    let v = Option::<Value>::deserialize(d)?;
    Ok(v.as_ref().map(value_to_string).unwrap_or_default())
}

pub fn de_opt_string_flex<'de, D>(d: D) -> Result<Option<String>, D::Error>
where
    D: Deserializer<'de>,
{
    let v = Option::<Value>::deserialize(d)?;
    Ok(match v {
        None | Some(Value::Null) => None,
        Some(other) => Some(value_to_string(&other)),
    })
}

pub fn de_f64_flex<'de, D>(d: D) -> Result<f64, D::Error>
where
    D: Deserializer<'de>,
{
    let v = Option::<Value>::deserialize(d)?;
    Ok(v.as_ref().and_then(value_to_f64).unwrap_or(0.0))
}

pub fn de_opt_f64_flex<'de, D>(d: D) -> Result<Option<f64>, D::Error>
where
    D: Deserializer<'de>,
{
    let v = Option::<Value>::deserialize(d)?;
    Ok(v.as_ref().and_then(value_to_f64))
}

pub fn de_opt_i64_flex<'de, D>(d: D) -> Result<Option<i64>, D::Error>
where
    D: Deserializer<'de>,
{
    let v = Option::<Value>::deserialize(d)?;
    Ok(v.as_ref().and_then(value_to_i64))
}

pub fn de_i64_default<'de, D>(d: D) -> Result<i64, D::Error>
where
    D: Deserializer<'de>,
{
    let v = Option::<Value>::deserialize(d)?;
    Ok(v.as_ref().and_then(value_to_i64).unwrap_or(0))
}

pub fn de_u32_default<'de, D>(d: D) -> Result<u32, D::Error>
where
    D: Deserializer<'de>,
{
    let v = Option::<Value>::deserialize(d)?;
    Ok(v.as_ref()
        .and_then(value_to_i64)
        .unwrap_or(0)
        .max(0) as u32)
}

pub fn de_bool_true<'de, D>(d: D) -> Result<bool, D::Error>
where
    D: Deserializer<'de>,
{
    let v = Option::<Value>::deserialize(d)?;
    Ok(match v {
        None | Some(Value::Null) => true,
        Some(other) => truthy(&other),
    })
}

pub fn de_bool_false<'de, D>(d: D) -> Result<bool, D::Error>
where
    D: Deserializer<'de>,
{
    let v = Option::<Value>::deserialize(d)?;
    Ok(v.as_ref().map(truthy).unwrap_or(false))
}

fn de_u32_list<'de, D>(d: D) -> Result<Vec<u32>, D::Error>
where
    D: Deserializer<'de>,
{
    let v = Option::<Value>::deserialize(d)?;
    let mut out = Vec::new();
    let push = |out: &mut Vec<u32>, val: &Value| {
        if let Some(n) = value_to_i64(val) {
            if n > 0 {
                out.push(n as u32);
            }
        }
    };
    match v {
        Some(Value::Array(arr)) => {
            for it in &arr {
                push(&mut out, it);
            }
        }
        Some(Value::Null) | None => {}
        Some(other) => push(&mut out, &other),
    }
    Ok(out)
}

fn de_string_list<'de, D>(d: D) -> Result<Vec<String>, D::Error>
where
    D: Deserializer<'de>,
{
    let v = Option::<Value>::deserialize(d)?;
    let mut out = Vec::new();
    match v {
        Some(Value::Array(arr)) => {
            for it in &arr {
                let s = value_to_string(it);
                if !s.trim().is_empty() {
                    out.push(s);
                }
            }
        }
        Some(Value::String(s)) => {
            if !s.trim().is_empty() {
                out.push(s);
            }
        }
        Some(other @ (Value::Number(_) | Value::Bool(_))) => out.push(value_to_string(&other)),
        _ => {}
    }
    Ok(out)
}

fn de_names<'de, D>(d: D) -> Result<Vec<String>, D::Error>
where
    D: Deserializer<'de>,
{
    let v = Option::<Value>::deserialize(d)?;
    let mut out = Vec::new();
    let push = |out: &mut Vec<String>, val: &Value| {
        let n = match val {
            Value::String(s) => s.trim().to_string(),
            Value::Object(o) => o
                .get("name")
                .or_else(|| o.get("title"))
                .map(value_to_string)
                .unwrap_or_default()
                .trim()
                .to_string(),
            Value::Null => String::new(),
            other => value_to_string(other).trim().to_string(),
        };
        if !n.is_empty() {
            out.push(n);
        }
    };
    match v {
        Some(Value::Array(arr)) => {
            for it in &arr {
                push(&mut out, it);
            }
        }
        Some(Value::Null) | None => {}
        Some(other) => push(&mut out, &other),
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// media models
// ---------------------------------------------------------------------------

fn true_() -> bool {
    true
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct Genre {
    #[serde(deserialize_with = "de_string_flex")]
    pub id: String,
    #[serde(deserialize_with = "de_string_flex")]
    pub name: String,
    #[serde(deserialize_with = "de_opt_string_flex")]
    pub slug: Option<String>,
}

fn de_genres<'de, D>(d: D) -> Result<Vec<Genre>, D::Error>
where
    D: Deserializer<'de>,
{
    let v = Option::<Value>::deserialize(d)?;
    let mut out = Vec::new();
    let push = |out: &mut Vec<Genre>, val: &Value| match val {
        Value::String(s) => {
            let s = s.trim();
            if !s.is_empty() {
                out.push(Genre {
                    id: String::new(),
                    name: s.to_string(),
                    slug: None,
                });
            }
        }
        Value::Object(_) => {
            if let Ok(g) = serde_json::from_value::<Genre>(val.clone()) {
                if !g.name.is_empty() || !g.id.is_empty() {
                    out.push(g);
                }
            }
        }
        _ => {}
    };
    match v {
        Some(Value::Array(arr)) => {
            for it in &arr {
                push(&mut out, it);
            }
        }
        Some(Value::Null) | None => {}
        Some(other) => push(&mut out, &other),
    }
    Ok(out)
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct CollectionSummary {
    #[serde(deserialize_with = "de_string_flex")]
    pub id: String,
    #[serde(deserialize_with = "de_string_flex")]
    pub slug: String,
    #[serde(deserialize_with = "de_string_flex")]
    pub title: String,
    #[serde(deserialize_with = "de_opt_string_flex")]
    pub description: Option<String>,
    #[serde(deserialize_with = "de_opt_string_flex")]
    pub kind: Option<String>,
    #[serde(deserialize_with = "de_opt_string_flex")]
    pub poster_path: Option<String>,
    #[serde(deserialize_with = "de_opt_string_flex")]
    pub backdrop_path: Option<String>,
    #[serde(deserialize_with = "de_opt_string_flex")]
    pub logo_path: Option<String>,
    #[serde(deserialize_with = "de_opt_i64_flex")]
    pub item_count: Option<i64>,
    #[serde(deserialize_with = "de_opt_i64_flex")]
    pub child_count: Option<i64>,
    #[serde(deserialize_with = "de_opt_string_flex")]
    pub first_release_date: Option<String>,
    #[serde(deserialize_with = "de_opt_string_flex")]
    pub last_release_date: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct MediaItem {
    #[serde(deserialize_with = "de_string_flex")]
    pub content_type: String,
    #[serde(deserialize_with = "de_string_flex")]
    pub id: String,
    #[serde(deserialize_with = "de_opt_string_flex")]
    pub slug: Option<String>,
    #[serde(alias = "name", deserialize_with = "de_string_flex")]
    pub title: String,
    #[serde(deserialize_with = "de_opt_string_flex")]
    pub poster_path: Option<String>,
    #[serde(deserialize_with = "de_opt_string_flex")]
    pub backdrop_path: Option<String>,
    #[serde(deserialize_with = "de_opt_string_flex")]
    pub still_path: Option<String>,
    #[serde(deserialize_with = "de_opt_string_flex")]
    pub logo_path: Option<String>,
    #[serde(deserialize_with = "de_opt_string_flex")]
    pub overview: Option<String>,
    #[serde(deserialize_with = "de_f64_flex")]
    pub vote_average: f64,
    #[serde(deserialize_with = "de_opt_string_flex")]
    pub release_date: Option<String>,
    #[serde(deserialize_with = "de_opt_string_flex")]
    pub first_air_date: Option<String>,
    #[serde(deserialize_with = "de_opt_string_flex")]
    pub quality: Option<String>,
    #[serde(deserialize_with = "de_opt_i64_flex")]
    pub number_of_seasons: Option<i64>,
    #[serde(deserialize_with = "de_opt_i64_flex")]
    pub number_of_episodes: Option<i64>,
    #[serde(deserialize_with = "de_opt_i64_flex")]
    pub runtime: Option<i64>,
    #[serde(default = "true_", deserialize_with = "de_bool_true")]
    pub has_video: bool,
    #[serde(deserialize_with = "de_genres")]
    pub genres: Vec<Genre>,
    #[serde(deserialize_with = "de_opt_string_flex")]
    pub country: Option<String>,
    #[serde(deserialize_with = "de_opt_string_flex")]
    pub original_language: Option<String>,
    #[serde(deserialize_with = "de_opt_string_flex")]
    pub status: Option<String>,
    #[serde(deserialize_with = "de_opt_string_flex")]
    pub tagline: Option<String>,
    #[serde(deserialize_with = "de_names")]
    pub director: Vec<String>,
    #[serde(deserialize_with = "de_names")]
    pub cast: Vec<String>,
    #[serde(deserialize_with = "de_names")]
    pub networks: Vec<String>,
    #[serde(deserialize_with = "de_names")]
    pub created_by: Vec<String>,
    #[serde(deserialize_with = "de_opt_string_flex")]
    pub series_title: Option<String>,
    #[serde(deserialize_with = "de_opt_string_flex")]
    pub series_slug: Option<String>,
    #[serde(deserialize_with = "de_opt_i64_flex")]
    pub season_number: Option<i64>,
    #[serde(deserialize_with = "de_opt_i64_flex")]
    pub episode_number: Option<i64>,
    #[serde(deserialize_with = "de_seasons")]
    pub seasons: Vec<SeasonInfo>,
    #[serde(deserialize_with = "de_collection_summaries")]
    pub collections: Vec<CollectionSummary>,
}

fn de_seasons<'de, D>(d: D) -> Result<Vec<SeasonInfo>, D::Error>
where
    D: Deserializer<'de>,
{
    let v = Option::<Value>::deserialize(d)?;
    Ok(match v {
        Some(Value::Array(arr)) => arr
            .iter()
            .filter_map(|it| serde_json::from_value::<SeasonInfo>(it.clone()).ok())
            .collect(),
        _ => Vec::new(),
    })
}

fn de_collection_summaries<'de, D>(d: D) -> Result<Vec<CollectionSummary>, D::Error>
where
    D: Deserializer<'de>,
{
    let v = Option::<Value>::deserialize(d)?;
    Ok(match v {
        Some(Value::Array(arr)) => arr
            .iter()
            .filter_map(|it| serde_json::from_value::<CollectionSummary>(it.clone()).ok())
            .collect(),
        _ => Vec::new(),
    })
}

impl MediaItem {
    /// Title with a fallback when the API only sent `name`.
    pub fn display_title(&self) -> &str {
        if !self.title.is_empty() {
            &self.title
        } else if let Some(s) = &self.series_title {
            s
        } else {
            ""
        }
    }

    pub fn is_series(&self) -> bool {
        self.content_type == "tv_series" || self.content_type == "series"
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct EpisodeItem {
    #[serde(deserialize_with = "de_string_flex")]
    pub id: String,
    #[serde(deserialize_with = "de_opt_i64_flex")]
    pub episode_number: Option<i64>,
    #[serde(deserialize_with = "de_string_flex")]
    pub name: String,
    #[serde(deserialize_with = "de_opt_string_flex")]
    pub overview: Option<String>,
    #[serde(deserialize_with = "de_opt_string_flex")]
    pub still_path: Option<String>,
    #[serde(deserialize_with = "de_opt_string_flex")]
    pub air_date: Option<String>,
    #[serde(deserialize_with = "de_opt_i64_flex")]
    pub runtime: Option<i64>,
    #[serde(deserialize_with = "de_f64_flex")]
    pub vote_average: f64,
    #[serde(deserialize_with = "de_opt_string_flex")]
    pub quality: Option<String>,
    #[serde(default = "true_", deserialize_with = "de_bool_true")]
    pub has_video: bool,
    #[serde(deserialize_with = "default_episode_type")]
    pub content_type: String,
}

fn default_episode_type<'de, D>(d: D) -> Result<String, D::Error>
where
    D: Deserializer<'de>,
{
    let v = Option::<Value>::deserialize(d)?;
    let s = v.as_ref().map(value_to_string).unwrap_or_default();
    Ok(if s.is_empty() {
        "episode".to_string()
    } else {
        s
    })
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct SeasonInfo {
    #[serde(deserialize_with = "de_string_flex")]
    pub id: String,
    #[serde(deserialize_with = "de_opt_i64_flex")]
    pub season_number: Option<i64>,
    #[serde(deserialize_with = "de_string_flex")]
    pub name: String,
    #[serde(deserialize_with = "de_opt_string_flex")]
    pub overview: Option<String>,
    #[serde(deserialize_with = "de_opt_string_flex")]
    pub poster_path: Option<String>,
    #[serde(deserialize_with = "de_opt_string_flex")]
    pub air_date: Option<String>,
    #[serde(deserialize_with = "de_opt_i64_flex")]
    pub episode_count: Option<i64>,
    pub episodes: Vec<EpisodeItem>,
    pub series: Option<MediaItem>,
}

impl SeasonInfo {
    pub fn number(&self) -> i64 {
        self.season_number.unwrap_or(0)
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct HomepageSection {
    #[serde(deserialize_with = "de_string_flex")]
    pub id: String,
    #[serde(rename = "type", deserialize_with = "de_string_flex")]
    pub section_type: String,
    #[serde(deserialize_with = "de_string_flex")]
    pub title: String,
    #[serde(deserialize_with = "de_opt_string_flex")]
    pub slug: Option<String>,
    #[serde(deserialize_with = "de_opt_string_flex")]
    pub description: Option<String>,
    #[serde(deserialize_with = "de_i64_default")]
    pub sort_order: i64,
    #[serde(deserialize_with = "de_bool_false")]
    pub show_ads: bool,
    #[serde(deserialize_with = "de_media_list")]
    pub data: Vec<MediaItem>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct HomepageData {
    pub above: Vec<HomepageSection>,
    pub below: Vec<HomepageSection>,
}

impl HomepageData {
    /// Iterate every section in display order (above, then below).
    pub fn sections(&self) -> impl Iterator<Item = &HomepageSection> {
        self.above.iter().chain(self.below.iter())
    }

    pub fn all_sections_mut(&mut self) -> impl Iterator<Item = &mut HomepageSection> {
        self.above.iter_mut().chain(self.below.iter_mut())
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct CountryOption {
    #[serde(deserialize_with = "de_string_flex")]
    pub code: String,
    #[serde(deserialize_with = "de_string_flex")]
    pub name: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct FilterOptions {
    #[serde(deserialize_with = "de_genres")]
    pub genres: Vec<Genre>,
    pub countries: Vec<CountryOption>,
    #[serde(deserialize_with = "de_string_list")]
    pub years: Vec<String>,
    #[serde(deserialize_with = "de_string_list")]
    pub qualities: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct Pagination {
    #[serde(deserialize_with = "de_u32_default")]
    pub page: u32,
    #[serde(deserialize_with = "de_u32_default")]
    pub limit: u32,
    #[serde(deserialize_with = "de_u32_default")]
    pub total: u32,
    #[serde(deserialize_with = "de_u32_default")]
    pub total_pages: u32,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct CatalogPage {
    #[serde(alias = "items", deserialize_with = "de_media_list")]
    pub data: Vec<MediaItem>,
    pub pagination: Pagination,
}

impl CatalogPage {
    pub fn items(&self) -> &[MediaItem] {
        &self.data
    }
    pub fn len(&self) -> usize {
        self.data.len()
    }
    pub fn is_empty(&self) -> bool {
        self.data.is_empty()
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct TrendingSearch {
    #[serde(deserialize_with = "de_string_list")]
    pub trending: Vec<String>,
    #[serde(deserialize_with = "de_media_list")]
    pub trending_details: Vec<MediaItem>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct CollectionSection {
    #[serde(deserialize_with = "de_string_flex")]
    pub id: String,
    #[serde(rename = "type", deserialize_with = "de_opt_string_flex")]
    pub section_type: Option<String>,
    #[serde(deserialize_with = "de_string_flex")]
    pub title: String,
    #[serde(deserialize_with = "de_opt_string_flex")]
    pub description: Option<String>,
    #[serde(deserialize_with = "de_media_list")]
    pub items: Vec<MediaItem>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct CollectionDetail {
    pub collection: CollectionSummary,
    pub breadcrumbs: Vec<Value>,
    #[serde(deserialize_with = "de_opt_string_flex")]
    pub canonical_slug: Option<String>,
    #[serde(deserialize_with = "de_bool_false")]
    pub is_canonical: bool,
    #[serde(deserialize_with = "de_opt_string_flex")]
    pub section_anchor: Option<String>,
    pub sections: Vec<CollectionSection>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct SubtitleTrack {
    #[serde(deserialize_with = "de_opt_string_flex")]
    pub path: Option<String>,
    #[serde(deserialize_with = "de_opt_string_flex")]
    pub url: Option<String>,
    #[serde(deserialize_with = "de_opt_string_flex")]
    pub lang: Option<String>,
    #[serde(deserialize_with = "de_opt_string_flex")]
    pub language: Option<String>,
    #[serde(deserialize_with = "de_opt_string_flex")]
    pub label: Option<String>,
}

impl SubtitleTrack {
    /// Path or full URL of the subtitle file.
    pub fn src(&self) -> Option<&str> {
        self.path
            .as_deref()
            .filter(|s| !s.is_empty())
            .or_else(|| self.url.as_deref().filter(|s| !s.is_empty()))
    }

    /// Raw language code (`lang` first, then `language`).
    pub fn lang_code(&self) -> &str {
        self.lang
            .as_deref()
            .filter(|s| !s.is_empty())
            .or_else(|| self.language.as_deref().filter(|s| !s.is_empty()))
            .unwrap_or("")
    }

    pub fn display_label(&self) -> String {
        if let Some(l) = self.label.as_deref().filter(|s| !s.trim().is_empty()) {
            return l.trim().to_string();
        }
        let lang = self.lang_code();
        if !lang.is_empty() {
            lang.to_ascii_uppercase()
        } else {
            "Subtitle".to_string()
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct Verification {
    #[serde(deserialize_with = "de_opt_string_flex")]
    pub site_key: Option<String>,
    #[serde(deserialize_with = "de_opt_string_flex")]
    pub action: Option<String>,
}

impl Verification {
    pub fn action_or_play(&self) -> String {
        self.action
            .clone()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "play".to_string())
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct PlayInfo {
    #[serde(deserialize_with = "de_string_flex")]
    pub kind: String,
    #[serde(deserialize_with = "de_opt_string_flex")]
    pub gate_token: Option<String>,
    #[serde(deserialize_with = "de_opt_f64_flex")]
    pub server_now: Option<f64>,
    #[serde(deserialize_with = "de_opt_f64_flex")]
    pub unlock_at: Option<f64>,
    #[serde(deserialize_with = "de_opt_string_flex")]
    pub viewer_tier: Option<String>,
    #[serde(deserialize_with = "de_opt_i64_flex")]
    pub max_height: Option<i64>,
    #[serde(deserialize_with = "de_opt_string_flex")]
    pub claim: Option<String>,
    #[serde(deserialize_with = "de_opt_string_flex")]
    pub master_url: Option<String>,
    #[serde(deserialize_with = "de_opt_string_flex")]
    pub renewal_token: Option<String>,
    pub verification: Option<Verification>,
    #[serde(deserialize_with = "de_subtitles")]
    pub subtitles: Vec<SubtitleTrack>,
    #[serde(deserialize_with = "de_u32_list")]
    pub preferred_heights: Vec<u32>,
    #[serde(skip)]
    pub raw: Value,
}

fn de_subtitles<'de, D>(d: D) -> Result<Vec<SubtitleTrack>, D::Error>
where
    D: Deserializer<'de>,
{
    let v = Option::<Value>::deserialize(d)?;
    Ok(match v {
        Some(Value::Array(arr)) => arr
            .iter()
            .filter_map(|it| serde_json::from_value::<SubtitleTrack>(it.clone()).ok())
            .collect(),
        _ => Vec::new(),
    })
}

impl PlayInfo {
    /// Milliseconds until unlock relative to the server clock.
    pub fn unlock_remaining_secs(&self) -> f64 {
        let unlock = self.unlock_at.unwrap_or(0.0);
        let now = self.server_now.unwrap_or(0.0);
        (unlock - now) / 1000.0
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct ClaimResponse {
    #[serde(deserialize_with = "de_string_flex")]
    pub kind: String,
    #[serde(deserialize_with = "de_opt_string_flex")]
    pub claim: Option<String>,
    #[serde(deserialize_with = "de_opt_string_flex")]
    pub renewal_token: Option<String>,
    #[serde(deserialize_with = "de_opt_f64_flex")]
    pub server_now: Option<f64>,
    #[serde(deserialize_with = "de_opt_f64_flex")]
    pub unlock_at: Option<f64>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct ResolvedStream {
    #[serde(deserialize_with = "de_string_flex")]
    pub url: String,
    #[serde(deserialize_with = "de_subtitles")]
    pub subtitles: Vec<SubtitleTrack>,
    #[serde(deserialize_with = "de_u32_list")]
    pub preferred_heights: Vec<u32>,
    #[serde(deserialize_with = "de_opt_string_flex")]
    pub renewal_token: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub claim: Option<Value>,
}

// ---------------------------------------------------------------------------
// store models (camelCase to match idlix_linux/store.py JSON files)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct ProgressEntry {
    #[serde(deserialize_with = "de_string_flex")]
    pub content_type: String,
    #[serde(deserialize_with = "de_string_flex")]
    pub id: String,
    #[serde(deserialize_with = "de_opt_string_flex")]
    pub slug: Option<String>,
    #[serde(deserialize_with = "de_opt_string_flex")]
    pub title: Option<String>,
    #[serde(deserialize_with = "de_opt_string_flex")]
    pub poster_path: Option<String>,
    #[serde(deserialize_with = "de_opt_string_flex")]
    pub backdrop_path: Option<String>,
    #[serde(deserialize_with = "de_opt_string_flex")]
    pub still_path: Option<String>,
    #[serde(deserialize_with = "de_opt_string_flex")]
    pub series_slug: Option<String>,
    #[serde(deserialize_with = "de_opt_string_flex")]
    pub series_title: Option<String>,
    #[serde(deserialize_with = "de_opt_i64_flex")]
    pub season_number: Option<i64>,
    #[serde(deserialize_with = "de_opt_i64_flex")]
    pub episode_number: Option<i64>,
    #[serde(deserialize_with = "de_f64_flex")]
    pub position: f64,
    #[serde(deserialize_with = "de_f64_flex")]
    pub duration: f64,
    #[serde(deserialize_with = "de_f64_flex")]
    pub updated_at: f64,
}

impl ProgressEntry {
    pub fn fraction(&self) -> f64 {
        if self.duration > 0.0 {
            (self.position / self.duration).clamp(0.0, 1.0)
        } else {
            0.0
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct WatchlistEntry {
    #[serde(deserialize_with = "de_string_flex")]
    pub content_type: String,
    #[serde(deserialize_with = "de_string_flex")]
    pub id: String,
    #[serde(deserialize_with = "de_opt_string_flex")]
    pub slug: Option<String>,
    #[serde(deserialize_with = "de_opt_string_flex")]
    pub title: Option<String>,
    #[serde(deserialize_with = "de_opt_string_flex")]
    pub poster_path: Option<String>,
    #[serde(deserialize_with = "de_opt_string_flex")]
    pub backdrop_path: Option<String>,
    #[serde(deserialize_with = "de_f64_flex")]
    pub vote_average: f64,
    #[serde(deserialize_with = "de_opt_string_flex")]
    pub release_date: Option<String>,
    #[serde(deserialize_with = "de_opt_string_flex")]
    pub first_air_date: Option<String>,
    #[serde(deserialize_with = "de_opt_string_flex")]
    pub quality: Option<String>,
    #[serde(deserialize_with = "de_opt_i64_flex")]
    pub number_of_seasons: Option<i64>,
    #[serde(default = "true_", deserialize_with = "de_bool_true")]
    pub has_video: bool,
    #[serde(deserialize_with = "de_f64_flex")]
    pub added_at: f64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct RecentWatchedEntry {
    #[serde(deserialize_with = "de_string_flex")]
    pub content_type: String,
    #[serde(deserialize_with = "de_string_flex")]
    pub id: String,
    #[serde(deserialize_with = "de_opt_string_flex")]
    pub slug: Option<String>,
    #[serde(deserialize_with = "de_opt_string_flex")]
    pub title: Option<String>,
    #[serde(deserialize_with = "de_opt_string_flex")]
    pub series_title: Option<String>,
    #[serde(deserialize_with = "de_opt_string_flex")]
    pub series_slug: Option<String>,
    #[serde(deserialize_with = "de_opt_i64_flex")]
    pub season_number: Option<i64>,
    #[serde(deserialize_with = "de_opt_i64_flex")]
    pub episode_number: Option<i64>,
    #[serde(deserialize_with = "de_opt_string_flex")]
    pub poster_path: Option<String>,
    #[serde(deserialize_with = "de_opt_string_flex")]
    pub backdrop_path: Option<String>,
    #[serde(deserialize_with = "de_opt_string_flex")]
    pub still_path: Option<String>,
    #[serde(deserialize_with = "de_f64_flex")]
    pub vote_average: f64,
    #[serde(deserialize_with = "de_opt_string_flex")]
    pub release_date: Option<String>,
    #[serde(deserialize_with = "de_opt_string_flex")]
    pub first_air_date: Option<String>,
    #[serde(deserialize_with = "de_opt_string_flex")]
    pub quality: Option<String>,
    #[serde(deserialize_with = "de_f64_flex")]
    pub watched_at: f64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct WatchedEntry {
    #[serde(deserialize_with = "de_string_flex")]
    pub content_type: String,
    #[serde(deserialize_with = "de_string_flex")]
    pub id: String,
    #[serde(deserialize_with = "de_opt_string_flex")]
    pub series_slug: Option<String>,
    #[serde(deserialize_with = "de_opt_i64_flex")]
    pub season_number: Option<i64>,
    #[serde(deserialize_with = "de_opt_i64_flex")]
    pub episode_number: Option<i64>,
    #[serde(deserialize_with = "de_f64_flex")]
    pub watched_at: f64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct BookmarkEntry {
    #[serde(deserialize_with = "de_string_flex")]
    pub content_type: String,
    #[serde(deserialize_with = "de_string_flex")]
    pub id: String,
    #[serde(deserialize_with = "de_opt_string_flex")]
    pub slug: Option<String>,
    #[serde(deserialize_with = "de_opt_string_flex")]
    pub title: Option<String>,
    #[serde(deserialize_with = "de_opt_string_flex")]
    pub poster_path: Option<String>,
    #[serde(deserialize_with = "de_opt_string_flex")]
    pub backdrop_path: Option<String>,
    #[serde(deserialize_with = "de_f64_flex")]
    pub vote_average: f64,
    #[serde(deserialize_with = "de_opt_string_flex")]
    pub release_date: Option<String>,
    #[serde(deserialize_with = "de_opt_string_flex")]
    pub first_air_date: Option<String>,
    #[serde(deserialize_with = "de_opt_string_flex")]
    pub quality: Option<String>,
    #[serde(deserialize_with = "de_opt_i64_flex")]
    pub number_of_seasons: Option<i64>,
    #[serde(default = "true_", deserialize_with = "de_bool_true")]
    pub has_video: bool,
    #[serde(deserialize_with = "de_string_flex")]
    pub folder: String,
    #[serde(deserialize_with = "de_string_flex")]
    pub note: String,
    #[serde(deserialize_with = "de_f64_flex")]
    pub bookmarked_at: f64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct SceneBookmark {
    #[serde(deserialize_with = "de_string_flex")]
    pub scene_id: String,
    #[serde(deserialize_with = "de_string_flex")]
    pub id: String,
    #[serde(deserialize_with = "de_string_flex")]
    pub content_type: String,
    #[serde(deserialize_with = "de_string_flex")]
    pub content_id: String,
    #[serde(deserialize_with = "de_opt_string_flex")]
    pub slug: Option<String>,
    #[serde(deserialize_with = "de_opt_string_flex")]
    pub series_slug: Option<String>,
    #[serde(deserialize_with = "de_opt_string_flex")]
    pub series_title: Option<String>,
    #[serde(deserialize_with = "de_opt_i64_flex")]
    pub season_number: Option<i64>,
    #[serde(deserialize_with = "de_opt_i64_flex")]
    pub episode_number: Option<i64>,
    #[serde(deserialize_with = "de_opt_string_flex")]
    pub title: Option<String>,
    #[serde(deserialize_with = "de_opt_string_flex")]
    pub poster_path: Option<String>,
    #[serde(deserialize_with = "de_opt_string_flex")]
    pub still_path: Option<String>,
    #[serde(deserialize_with = "de_f64_flex")]
    pub position: f64,
    #[serde(deserialize_with = "de_string_flex")]
    pub label: String,
    #[serde(deserialize_with = "de_f64_flex")]
    pub created_at: f64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct MissingRequest {
    #[serde(deserialize_with = "de_string_flex")]
    pub id: String,
    #[serde(deserialize_with = "de_string_flex")]
    pub title: String,
    #[serde(deserialize_with = "de_string_flex")]
    pub content_type: String,
    #[serde(deserialize_with = "de_string_flex")]
    pub year: String,
    #[serde(deserialize_with = "de_string_flex")]
    pub note: String,
    #[serde(deserialize_with = "de_string_flex")]
    pub status: String,
    #[serde(deserialize_with = "de_opt_string_flex")]
    pub matched_slug: Option<String>,
    #[serde(deserialize_with = "de_opt_string_flex")]
    pub matched_title: Option<String>,
    #[serde(deserialize_with = "de_opt_string_flex")]
    pub matched_type: Option<String>,
    #[serde(deserialize_with = "de_opt_string_flex")]
    pub matched_poster: Option<String>,
    #[serde(deserialize_with = "de_f64_flex")]
    pub created_at: f64,
    #[serde(deserialize_with = "de_opt_f64_flex")]
    pub checked_at: Option<f64>,
}

// ---------------------------------------------------------------------------
// prefs / settings (snake_case keys in prefs.json, as on Linux)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct CaptionPrefs {
    #[serde(deserialize_with = "de_string_flex")]
    pub font: String,
    #[serde(deserialize_with = "de_string_flex")]
    pub text: String,
    #[serde(deserialize_with = "de_i64_default")]
    pub scale: i64,
    #[serde(deserialize_with = "de_string_flex")]
    pub color: String,
    #[serde(deserialize_with = "de_i64_default")]
    pub opacity: i64,
    #[serde(deserialize_with = "de_i64_default")]
    pub position: i64,
    #[serde(deserialize_with = "de_i64_default")]
    pub latency: i64,
    #[serde(deserialize_with = "de_string_flex")]
    pub language: String,
    #[serde(default = "true_", deserialize_with = "de_bool_true")]
    pub enabled: bool,
}

impl Default for CaptionPrefs {
    fn default() -> Self {
        Self {
            font: "sans-serif".into(),
            text: "#FFFFFF".into(),
            scale: 100,
            color: "#000000".into(),
            opacity: 55,
            position: 0,
            latency: 0,
            language: "id".into(),
            enabled: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct AppSettings {
    #[serde(deserialize_with = "de_string_flex")]
    pub hwdec: String,
    #[serde(deserialize_with = "de_i64_default")]
    pub max_quality: i64,
    #[serde(deserialize_with = "de_string_flex")]
    pub audio_lang: String,
    #[serde(deserialize_with = "de_string_flex")]
    pub sub_lang: String,
    #[serde(default = "true_", deserialize_with = "de_bool_true")]
    pub sub_enabled: bool,
    #[serde(deserialize_with = "de_string_flex")]
    pub sub_ass_override: String,
    #[serde(deserialize_with = "de_bool_false")]
    pub volume_boost: bool,
    #[serde(default = "true_", deserialize_with = "de_bool_true")]
    pub autoplay_next: bool,
    #[serde(deserialize_with = "de_i64_default")]
    pub skip_intro_secs: i64,
    #[serde(deserialize_with = "de_i64_default")]
    pub skip_outro_secs: i64,
    #[serde(deserialize_with = "de_i64_default")]
    pub window_width: i64,
    #[serde(deserialize_with = "de_i64_default")]
    pub window_height: i64,
    #[serde(deserialize_with = "de_bool_false")]
    pub window_maximized: bool,
    #[serde(default = "true_", deserialize_with = "de_bool_true")]
    pub low_ram_mode: bool,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            hwdec: "auto".into(),
            max_quality: 720,
            audio_lang: "en".into(),
            sub_lang: "id".into(),
            sub_enabled: true,
            sub_ass_override: "strip".into(),
            volume_boost: false,
            autoplay_next: true,
            skip_intro_secs: 85,
            skip_outro_secs: 90,
            window_width: 1360,
            window_height: 860,
            window_maximized: false,
            low_ram_mode: true,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Prefs {
    pub captions: CaptionPrefs,
    pub settings: AppSettings,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct BackupBundle {
    pub version: u32,
    #[serde(rename = "exportedAt")]
    pub exported_at: f64,
    pub wishlist: serde_json::Map<String, Value>,
    pub bookmarks: serde_json::Map<String, Value>,
    pub bookmark_folders: Vec<String>,
    pub scenes: Vec<Value>,
    pub recent_watched: serde_json::Map<String, Value>,
    pub watched: serde_json::Map<String, Value>,
    pub missing_requests: Vec<Value>,
    pub history: serde_json::Map<String, Value>,
    pub prefs: serde_json::Map<String, Value>,
}

impl Default for BackupBundle {
    fn default() -> Self {
        Self {
            version: 1,
            exported_at: 0.0,
            wishlist: Default::default(),
            bookmarks: Default::default(),
            bookmark_folders: Vec::new(),
            scenes: Vec::new(),
            recent_watched: Default::default(),
            watched: Default::default(),
            missing_requests: Vec::new(),
            history: Default::default(),
            prefs: Default::default(),
        }
    }
}

// ---------------------------------------------------------------------------
// navigation route
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum NavRoute {
    Home,
    Movies,
    TvShows,
    Popular,
    Library,
    Movie(String),
    Series(String),
    Collection(String),
    Search(String),
}

impl Default for NavRoute {
    fn default() -> Self {
        NavRoute::Home
    }
}

impl NavRoute {
    pub fn key(&self) -> String {
        match self {
            NavRoute::Home => "home".into(),
            NavRoute::Movies => "movies".into(),
            NavRoute::TvShows => "tv".into(),
            NavRoute::Popular => "popular".into(),
            NavRoute::Library => "library".into(),
            NavRoute::Movie(s) => format!("movie:{s}"),
            NavRoute::Series(s) => format!("series:{s}"),
            NavRoute::Collection(s) => format!("collection:{s}"),
            NavRoute::Search(q) => format!("search:{q}"),
        }
    }

    pub fn from_key(key: &str) -> NavRoute {
        if let Some(rest) = key.strip_prefix("movie:") {
            return NavRoute::Movie(rest.to_string());
        }
        if let Some(rest) = key.strip_prefix("series:") {
            return NavRoute::Series(rest.to_string());
        }
        if let Some(rest) = key.strip_prefix("collection:") {
            return NavRoute::Collection(rest.to_string());
        }
        if let Some(rest) = key.strip_prefix("search:") {
            return NavRoute::Search(rest.to_string());
        }
        match key {
            "movies" => NavRoute::Movies,
            "tv" => NavRoute::TvShows,
            "popular" => NavRoute::Popular,
            "library" => NavRoute::Library,
            _ => NavRoute::Home,
        }
    }
}

// ---------------------------------------------------------------------------
// helpers
// ---------------------------------------------------------------------------

fn infer_content_type(content: &Value) -> String {
    let has_first_air = content
        .get("firstAirDate")
        .map(|v| !v.is_null() && value_to_string(v) != "")
        .unwrap_or(false);
    let has_release = content
        .get("releaseDate")
        .map(|v| !v.is_null() && value_to_string(v) != "")
        .unwrap_or(false);
    if has_first_air && !has_release {
        "tv_series".into()
    } else {
        "movie".into()
    }
}

/// Normalize a wrapped homepage item, a flat search item or a latest-episode
/// item into a single `MediaItem`. Mirrors `_unwrap_item` + `_build_item_meta`.
pub fn unwrap_media_item(item: &Value) -> Option<MediaItem> {
    let obj = item.as_object()?;

    // Wrapped homepage / collection entries: {"contentType", "content": {...}}.
    if let Some(inner) = obj.get("content").and_then(|c| c.as_object()) {
        let mut merged = inner.clone();
        let ct = obj
            .get("contentType")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .or_else(|| {
                inner
                    .get("contentType")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.is_empty())
            })
            .map(|s| s.to_string())
            .unwrap_or_else(|| infer_content_type(&Value::Object(merged.clone())));
        merged.insert("contentType".into(), Value::String(ct));

        let title_missing = merged
            .get("title")
            .map(|v| v.is_null() || value_to_string(v).is_empty())
            .unwrap_or(true);
        if title_missing {
            if let Some(t) = obj.get("title").filter(|v| !v.is_null()) {
                merged.insert("title".into(), t.clone());
            }
        }
        if let Some(name) = obj.get("name").filter(|v| !v.is_null()) {
            let title_missing_now = merged
                .get("title")
                .map(|v| v.is_null() || value_to_string(v).is_empty())
                .unwrap_or(true);
            if title_missing_now {
                merged.insert("title".into(), name.clone());
            }
        }
        let overview_missing = merged
            .get("overview")
            .map(|v| v.is_null() || value_to_string(v).is_empty())
            .unwrap_or(true);
        if overview_missing {
            if let Some(d) = obj.get("description").filter(|v| !v.is_null()) {
                merged.insert("overview".into(), d.clone());
            }
        }
        if let Some(bd) = obj.get("backdropOverride").filter(|v| !v.is_null()) {
            merged.insert("backdropPath".into(), bd.clone());
        }
        return media_item_from_map(merged);
    }

    // Flat item (search results, catalog entries, latest_episodes).
    let mut m = obj.clone();

    if let Some(series) = obj.get("series").and_then(|s| s.as_object()) {
        if m.get("seriesTitle").map_or(true, |v| v.is_null()) {
            if let Some(v) = series.get("title").filter(|v| !v.is_null()) {
                m.insert("seriesTitle".into(), v.clone());
            }
        }
        if m.get("seriesSlug").map_or(true, |v| v.is_null()) {
            if let Some(v) = series.get("slug").filter(|v| !v.is_null()) {
                m.insert("seriesSlug".into(), v.clone());
            }
        }
        if m.get("posterPath").map_or(true, |v| v.is_null()) {
            if let Some(v) = series.get("posterPath").filter(|v| !v.is_null()) {
                m.insert("posterPath".into(), v.clone());
            }
        }
        if m.get("firstAirDate").map_or(true, |v| v.is_null()) {
            if let Some(v) = series.get("firstAirDate").filter(|v| !v.is_null()) {
                m.insert("firstAirDate".into(), v.clone());
            }
        }
    }
    if let Some(season) = obj.get("season").and_then(|s| s.as_object()) {
        if m.get("seasonNumber").map_or(true, |v| v.is_null()) {
            if let Some(v) = season.get("seasonNumber").filter(|v| !v.is_null()) {
                m.insert("seasonNumber".into(), v.clone());
            }
        }
    }
    let title_missing = m
        .get("title")
        .map(|v| v.is_null() || value_to_string(v).is_empty())
        .unwrap_or(true);
    if title_missing {
        if let Some(name) = obj.get("name").filter(|v| !v.is_null()) {
            m.insert("title".into(), name.clone());
        }
    }
    let ct_missing = m
        .get("contentType")
        .and_then(|v| v.as_str())
        .map(|s| s.is_empty())
        .unwrap_or(true);
    if ct_missing {
        m.insert(
            "contentType".into(),
            Value::String(infer_content_type(&Value::Object(m.clone()))),
        );
    }
    let has_any = ["id", "slug", "title", "name"].iter().any(|k| {
        obj.get(*k)
            .map(|v| !v.is_null() && value_to_string(v) != "")
            .unwrap_or(false)
    });
    if !has_any {
        return None;
    }
    media_item_from_map(m)
}

/// Deserialize while resolving the `title`/`name` alias conflict: `MediaItem`
/// aliases `name` to `title`, so a map that kept both would be rejected as a
/// duplicate field.
fn media_item_from_map(mut m: serde_json::Map<String, Value>) -> Option<MediaItem> {
    let has_title = m
        .get("title")
        .map(|v| !v.is_null() && value_to_string(v) != "")
        .unwrap_or(false);
    if has_title && m.contains_key("name") {
        m.remove("name");
    }
    serde_json::from_value::<MediaItem>(Value::Object(m)).ok()
}

fn de_media_list<'de, D>(d: D) -> Result<Vec<MediaItem>, D::Error>
where
    D: Deserializer<'de>,
{
    let v = Option::<Value>::deserialize(d)?;
    Ok(match v {
        Some(Value::Array(arr)) => arr.iter().filter_map(unwrap_media_item).collect(),
        Some(Value::Object(_)) => unwrap_media_item(v.as_ref().unwrap())
            .into_iter()
            .collect(),
        _ => Vec::new(),
    })
}

/// "NN% Match" percentage used in cards (0 means hide it).
pub fn match_percent(vote_average: f64) -> u32 {
    if !vote_average.is_finite() || vote_average <= 0.0 {
        return 0;
    }
    (62.0 + vote_average * 4.0)
        .clamp(50.0, 99.0)
        .round_ties_even() as u32
}

/// Compact quality badge: maps BluRay variants to BLU-RAY and caps at 8 chars.
pub fn short_quality(q: &str) -> String {
    let s = q.trim().to_ascii_uppercase();
    if s.is_empty() {
        return String::new();
    }
    if matches!(s.as_str(), "BLURAY" | "BLU-RAY" | "BDRIP") {
        return "BLU-RAY".to_string();
    }
    s.chars().take(8).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn media_item_forgiving_deser() {
        let item: MediaItem = serde_json::from_value(json!({
            "id": 12345,
            "title": "Test",
            "voteAverage": "7.91",
            "contentType": "movie"
        }))
        .unwrap();
        assert_eq!(item.id, "12345");
        assert_eq!(item.vote_average, 7.91);
        assert!(item.has_video);
        assert!(item.slug.is_none());

        let item2: MediaItem = serde_json::from_value(json!({
            "id": "abc",
            "name": "Episode Title",
            "voteAverage": 8.2,
            "hasVideo": false,
            "genres": {"id": 1, "name": "Drama"}
        }))
        .unwrap();
        assert_eq!(item2.title, "Episode Title");
        assert!(!item2.has_video);
        assert_eq!(item2.genres.len(), 1);
        assert_eq!(item2.genres[0].name, "Drama");
    }

    #[test]
    fn unwrap_wrapped_and_latest_episode() {
        let wrapped = json!({
            "id": "wrap-1",
            "contentType": "tv_series",
            "title": "Wrapper title",
            "description": "Wrapper overview",
            "backdropOverride": "/override.jpg",
            "content": {
                "id": "content-1",
                "title": "Real Title",
                "slug": "real-title",
                "voteAverage": "8.5",
                "firstAirDate": "2024-01-01",
                "posterPath": "/p.jpg"
            }
        });
        let m = unwrap_media_item(&wrapped).unwrap();
        assert_eq!(m.id, "content-1");
        assert_eq!(m.title, "Real Title");
        assert_eq!(m.content_type, "tv_series");
        assert_eq!(m.backdrop_path.as_deref(), Some("/override.jpg"));
        assert_eq!(m.overview.as_deref(), Some("Wrapper overview"));
        assert_eq!(m.vote_average, 8.5);

        let ep = json!({
            "id": "ep-1",
            "name": "One Drop From Elimination",
            "episodeNumber": 7,
            "stillPath": "/s.jpg",
            "voteAverage": "0.00",
            "quality": null,
            "hasVideo": true,
            "season": {"seasonNumber": 3},
            "series": {
                "title": "Beast Games",
                "slug": "beast-games-2024",
                "posterPath": "/poster.jpg",
                "firstAirDate": "2024-12-19"
            },
            "contentType": "episode"
        });
        let e = unwrap_media_item(&ep).unwrap();
        assert_eq!(e.content_type, "episode");
        assert_eq!(e.title, "One Drop From Elimination");
        assert_eq!(e.episode_number, Some(7));
        assert_eq!(e.season_number, Some(3));
        assert_eq!(e.series_title.as_deref(), Some("Beast Games"));
        assert_eq!(e.series_slug.as_deref(), Some("beast-games-2024"));
        assert_eq!(e.poster_path.as_deref(), Some("/poster.jpg"));
        assert_eq!(e.first_air_date.as_deref(), Some("2024-12-19"));
        assert!(unwrap_media_item(&json!({})).is_none());
        assert!(unwrap_media_item(&json!("nope")).is_none());
    }

    #[test]
    fn homepage_and_catalog_deser() {
        let home: HomepageData = serde_json::from_value(json!({
            "above": [{
                "id": "s1",
                "type": "featured",
                "title": "Featured",
                "showAds": false,
                "data": [
                    {"contentType": "movie", "content": {"id": 1, "title": "A", "voteAverage": "6.5"}}
                ]
            }],
            "below": [{
                "id": "s2",
                "type": "latest_episodes",
                "title": "",
                "data": [{
                    "id": "ep", "name": "Ep", "episodeNumber": 1,
                    "season": {"seasonNumber": 2},
                    "series": {"title": "Show", "slug": "show", "firstAirDate": "2020-01-01"}
                }]
            }]
        }))
        .unwrap();
        assert_eq!(home.above[0].data[0].id, "1");
        assert_eq!(home.below[0].data[0].title, "Ep");
        assert_eq!(home.below[0].data[0].series_title.as_deref(), Some("Show"));

        let page: CatalogPage = serde_json::from_value(json!({
            "data": [{"id": "m1", "title": "Movie", "voteAverage": "7.91", "hasVideo": true}],
            "pagination": {"page": 1, "limit": 24, "total": 100, "totalPages": 5}
        }))
        .unwrap();
        assert_eq!(page.len(), 1);
        assert_eq!(page.pagination.total, 100);
        assert_eq!(page.pagination.total_pages, 5);
    }

    #[test]
    fn filters_and_subtitles_flex() {
        let f: FilterOptions = serde_json::from_value(json!({
            "genres": [{"id": 1, "name": "Action", "slug": "action"}],
            "countries": [{"code": "US", "name": "United States"}],
            "years": ["2026", 2025, null],
            "qualities": ["4K", "BLU-RAY"]
        }))
        .unwrap();
        assert_eq!(f.genres[0].id, "1");
        assert_eq!(f.years, vec!["2026", "2025"]);
        assert_eq!(f.qualities.len(), 2);

        let sub: SubtitleTrack = serde_json::from_value(json!({"path": "/a.vtt", "language": "en"})).unwrap();
        assert_eq!(sub.src(), Some("/a.vtt"));
        assert_eq!(sub.lang_code(), "en");
        assert_eq!(sub.display_label(), "EN");
    }

    #[test]
    fn settings_defaults_and_helpers() {
        let s = AppSettings::default();
        assert_eq!(s.hwdec, "auto");
        assert_eq!(s.max_quality, 720);
        assert!(s.low_ram_mode);
        let c = CaptionPrefs::default();
        assert_eq!(c.language, "id");
        assert!(c.enabled);

        assert_eq!(match_percent(8.0), 94);
        assert_eq!(match_percent(0.0), 0);
        assert_eq!(match_percent(11.0), 99);
        assert_eq!(match_percent(1.0), 66);
        assert_eq!(short_quality("bluray"), "BLU-RAY");
        assert_eq!(short_quality("BDRIP"), "BLU-RAY");
        assert_eq!(short_quality("WEB-DL"), "WEB-DL");
        assert_eq!(short_quality("WEB-DL-EXTENDED"), "WEB-DL-E");
        assert_eq!(short_quality(""), "");
    }

    #[test]
    fn nav_route_roundtrip() {
        for r in [
            NavRoute::Home,
            NavRoute::Movies,
            NavRoute::TvShows,
            NavRoute::Popular,
            NavRoute::Library,
            NavRoute::Movie("x".into()),
            NavRoute::Series("y".into()),
            NavRoute::Collection("c".into()),
            NavRoute::Search("hello".into()),
        ] {
            assert_eq!(NavRoute::from_key(&r.key()), r);
        }
    }
}
