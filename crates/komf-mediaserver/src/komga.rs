//! Komga REST 客户端 —— 对应 Kotlin 中由 `io.github.sndr:komga-client` 库提供、
//! 经 `KomgaMediaServerClientAdapter` 适配的能力。
//!
//! 本移植直接基于 Komga REST API v1 实现。认证只在建立会话时使用静态凭证
//! （`X-API-Key` 优先，否则 Basic）；会话建立后复用服务端会话（`X-Auth-Token`
//! 响应头优先，回退 `Set-Cookie`），不再每请求携带凭证——对应 Kotlin 的
//! `AcceptAllCookiesStorage`，避免每个请求都在服务端记一条认证活动。
//! 每次响应回来都会刷新存储的会话（服务端轮换即跟随），会话失效（401）则
//! 清掉并用静态凭证重试一次。
use crate::client::{MediaServerClient, MediaServerError};
use crate::config::AlternateTitleLabelsConfig;
use crate::http_util::ensure_success;
use crate::model::*;
use komf_core::model::{Image, ReadingDirection, SeriesStatus, TitleType, WebLink};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::sync::Arc;

const API_PREFIX: &str = "/api/v1";
/// Komga 会话头（Spring Session header 策略）：请求带此头即按会话认证，
/// 认证成功时服务端经同一响应头返回会话 ID。
const X_AUTH_TOKEN: &str = "x-auth-token";

// ---------------------------------------------------------------------------
// Komga DTO（响应）
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KomgaSeriesDto {
    pub id: String,
    pub library_id: String,
    pub name: String,
    pub books_count: i32,
    pub metadata: KomgaSeriesMetadataDto,
    /// komga SeriesDto.booksMetadata：系列聚合书籍元数据（含书籍级 links 并集）
    #[serde(default)]
    pub books_metadata: Option<KomgaBookMetadataAggregationDto>,
    pub url: String,
    #[serde(default)]
    pub deleted: bool,
    /// oneshot 单本系列（mylar 导出文件名区分用）。
    #[serde(default)]
    pub oneshot: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KomgaBookMetadataAggregationDto {
    #[serde(default)]
    pub links: Vec<KomgaWebLinkDto>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KomgaSeriesMetadataDto {
    pub status: Option<String>,
    pub status_lock: bool,
    pub title: String,
    pub title_lock: bool,
    pub title_sort: String,
    pub title_sort_lock: bool,
    #[serde(default)]
    pub alternate_titles: Vec<KomgaAlternateTitleDto>,
    pub alternate_titles_lock: bool,
    pub summary: String,
    pub summary_lock: bool,
    pub reading_direction: Option<String>,
    pub reading_direction_lock: bool,
    pub publisher: Option<String>,
    pub publisher_lock: bool,
    pub age_rating: Option<i32>,
    pub age_rating_lock: bool,
    pub language: Option<String>,
    pub language_lock: bool,
    pub genres: Vec<String>,
    pub genres_lock: bool,
    pub tags: Vec<String>,
    pub tags_lock: bool,
    pub total_book_count: Option<i32>,
    pub total_book_count_lock: bool,
    pub links: Vec<KomgaWebLinkDto>,
    pub links_lock: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KomgaAlternateTitleDto {
    pub label: String,
    pub title: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KomgaWebLinkDto {
    pub label: String,
    pub url: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KomgaCollectionDto {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub series_ids: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KomgaPage<T> {
    pub content: Vec<T>,
    pub number: i32,
    pub total_elements: i64,
    pub total_pages: i32,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KomgaThumbnailDto {
    pub id: String,
    pub r#type: String,
    pub selected: bool,
    #[serde(default)]
    pub series_id: Option<String>,
    #[serde(default)]
    pub book_id: Option<String>,
    #[serde(default)]
    pub file_size: Option<i64>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KomgaBookDto {
    pub id: String,
    pub series_id: String,
    pub library_id: Option<String>,
    pub series_title: String,
    pub name: String,
    pub url: String,
    #[serde(default)]
    pub file_name: String,
    pub number: i32,
    pub oneshot: bool,
    pub metadata: KomgaBookMetadataDto,
    #[serde(default)]
    pub deleted: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KomgaBookMetadataDto {
    pub title: String,
    pub title_lock: bool,
    pub summary: String,
    pub summary_lock: bool,
    pub number: Option<String>,
    pub number_lock: bool,
    /// Komga 返回数值（float）；映射时按 Kotlin `Float.toString()` 语义转字符串。
    pub number_sort: f64,
    pub number_sort_lock: bool,
    pub release_date: Option<String>,
    pub release_date_lock: bool,
    #[serde(default)]
    pub authors: Vec<KomgaAuthorDto>,
    pub authors_lock: bool,
    #[serde(default)]
    pub tags: Vec<String>,
    pub tags_lock: bool,
    pub isbn: Option<String>,
    pub isbn_lock: bool,
    #[serde(default)]
    pub links: Vec<KomgaWebLinkDto>,
    pub links_lock: bool,
    /// 能力探测：Komga ≥1.29 / kmrs ≥0.27.3 的书籍 metadata 带 `notableEntities` 键
    /// （旧版本无该键 → false）。只关心「键是否存在」，值本身丢弃。
    #[serde(
        rename = "notableEntities",
        default,
        deserialize_with = "any_json_value_present"
    )]
    pub supports_notable_entities: bool,
    #[serde(default)]
    pub notable_entities_lock: bool,
}

/// 反序列化任意 JSON 值并返回 true（字段存在即代表服务端支持该能力）。
fn any_json_value_present<'de, D>(deserializer: D) -> Result<bool, D::Error>
where
    D: serde::Deserializer<'de>,
{
    use serde::de::IgnoredAny;
    IgnoredAny::deserialize(deserializer)?;
    Ok(true)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KomgaAuthorDto {
    pub name: String,
    pub role: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KomgaLibraryDto {
    pub id: String,
    pub name: String,
    pub root: String,
}

// ---------------------------------------------------------------------------
// Komga 更新请求（PatchValue 语义：省略=不修改，null=清空，值=设置）
// ---------------------------------------------------------------------------

/// 对应 Kotlin komga-client 的 `PatchValue`。
/// `None` 表示 Unset（序列化时省略字段）；`Some(None)` 表示显式 null；`Some(Some(v))` 表示值。
pub type PatchValue<T> = Option<Option<T>>;

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KomgaSeriesMetadataUpdateRequest {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: PatchValue<Option<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: PatchValue<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title_sort: PatchValue<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub alternate_titles: PatchValue<Vec<KomgaAlternateTitleDto>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub summary: PatchValue<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub publisher: PatchValue<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reading_direction: PatchValue<Option<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub age_rating: PatchValue<Option<i32>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub language: PatchValue<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub genres: PatchValue<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tags: PatchValue<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total_book_count: PatchValue<Option<i32>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub links: PatchValue<Vec<KomgaWebLinkDto>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status_lock: PatchValue<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title_lock: PatchValue<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title_sort_lock: PatchValue<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub alternate_titles_lock: PatchValue<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub summary_lock: PatchValue<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub publisher_lock: PatchValue<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reading_direction_lock: PatchValue<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub age_rating_lock: PatchValue<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub language_lock: PatchValue<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub genres_lock: PatchValue<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tags_lock: PatchValue<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total_book_count_lock: PatchValue<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub links_lock: PatchValue<bool>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KomgaBookMetadataUpdateRequest {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: PatchValue<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub summary: PatchValue<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub number: PatchValue<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub number_sort: PatchValue<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub release_date: PatchValue<Option<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub authors: PatchValue<Vec<KomgaAuthorDto>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tags: PatchValue<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub isbn: PatchValue<Option<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub links: PatchValue<Vec<KomgaWebLinkDto>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub notable_entities: PatchValue<Vec<KomgaNotableEntityDto>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title_lock: PatchValue<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub summary_lock: PatchValue<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub number_lock: PatchValue<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub number_sort_lock: PatchValue<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub release_date_lock: PatchValue<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub authors_lock: PatchValue<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tags_lock: PatchValue<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub isbn_lock: PatchValue<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub links_lock: PatchValue<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub notable_entities_lock: PatchValue<bool>,
}

/// 书籍重要实体（Komga ≥1.29 `BookMetadataUpdateDto.notableEntities`）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KomgaNotableEntityDto {
    pub kind: String,
    pub name: String,
}

// ---------------------------------------------------------------------------
// Komga 客户端
// ---------------------------------------------------------------------------

pub struct KomgaClient {
    http: reqwest::Client,
    base_uri: String,
    username: String,
    password: String,
    api_key: Option<String>,
    /// 已建立的服务端会话（`X-Auth-Token` 优先，回退 cookie）。
    session: Arc<tokio::sync::Mutex<KomgaSession>>,
    thumbnail_size_limit: u64,
    alternate_title_labels: AlternateTitleLabelsConfig,
    /// postProcessing.alternativeSeriesTitleLanguages：备用标题存在语言时仅写入配置内语言。
    alternative_title_languages: Vec<String>,
    /// 服务端 notableEntities 能力（三态，避免重复探测）：
    /// 0=未知，1=支持，2=不支持（旧 Komga / 代理裁剪字段）。
    notable_entities_support: std::sync::atomic::AtomicU8,
}

/// Komga 服务端会话：每次响应回来刷新（`store_from_headers`），后续请求复用。
#[derive(Debug, Default)]
struct KomgaSession {
    /// 服务端经 `X-Auth-Token` 响应头下发的会话 ID。
    auth_token: Option<String>,
    /// `Set-Cookie` 回退：cookie 名 -> 值（如 `KOMGA-SESSION`）。
    cookies: BTreeMap<String, String>,
}

impl KomgaSession {
    fn is_empty(&self) -> bool {
        self.auth_token.is_none() && self.cookies.is_empty()
    }

    fn clear(&mut self) {
        self.auth_token = None;
        self.cookies.clear();
    }

    /// 从响应头刷新会话：`X-Auth-Token`（空值表示服务端使会话失效，即清掉），
    /// 以及 `Set-Cookie`（取值 `name=value`，删除语义即移除）。
    fn store_from_headers(&mut self, headers: &reqwest::header::HeaderMap) {
        if let Some(value) = headers.get(X_AUTH_TOKEN).and_then(|v| v.to_str().ok()) {
            if value.is_empty() {
                self.auth_token = None;
            } else {
                self.auth_token = Some(value.to_string());
            }
        }
        for raw in headers
            .get_all(reqwest::header::SET_COOKIE)
            .iter()
            .filter_map(|v| v.to_str().ok())
        {
            let pair = raw.split(';').next().unwrap_or("").trim();
            let mut kv = pair.splitn(2, '=');
            match (kv.next(), kv.next()) {
                (Some(name), Some(value)) => {
                    let name = name.trim();
                    if name.is_empty() {
                        continue;
                    }
                    let value = value.trim().trim_matches('"').to_string();
                    let deleted =
                        value.is_empty() || raw.to_ascii_lowercase().contains("max-age=0");
                    if deleted {
                        self.cookies.remove(name);
                    } else {
                        self.cookies.insert(name.to_string(), value);
                    }
                }
                _ => {}
            }
        }
    }
}

impl KomgaClient {
    pub fn new(
        base_uri: &str,
        username: &str,
        password: &str,
        api_key: &str,
        thumbnail_size_limit: u64,
        alternate_title_labels: AlternateTitleLabelsConfig,
        alternative_title_languages: Vec<String>,
    ) -> Result<Self, MediaServerError> {
        let base_uri = base_uri.trim_end_matches('/').to_string();
        let mut headers = reqwest::header::HeaderMap::new();
        if let Ok(value) = reqwest::header::HeaderValue::from_str("dyphire/komf-rs") {
            headers.insert(reqwest::header::USER_AGENT, value);
        }
        let http = reqwest::Client::builder()
            .default_headers(headers)
            .connect_timeout(std::time::Duration::from_secs(30))
            .build()
            .map_err(MediaServerError::Http)?;
        Ok(Self {
            http,
            base_uri,
            username: username.to_string(),
            password: password.to_string(),
            api_key: (!api_key.is_empty()).then(|| api_key.to_string()),
            session: Arc::new(tokio::sync::Mutex::new(KomgaSession::default())),
            thumbnail_size_limit,
            alternate_title_labels,
            alternative_title_languages,
            notable_entities_support: std::sync::atomic::AtomicU8::new(0),
        })
    }

    fn url(&self, path: &str) -> String {
        format!("{}{}", self.base_uri, path)
    }

    async fn has_session(&self) -> bool {
        !self.session.lock().await.is_empty()
    }

    /// 系列/书籍缩略图上传共享实现（两版 public 函数仅 URL 与最小尺寸守卫不同，
    /// 其余 413 降级、尺寸收敛、multipart 重建重试逐字节相同）：
    /// 413 / 过大降级：每轮把最长边减半重编码重试，最多 3 轮
    /// （对齐 KomgaBangumi.user.js 换更小尺寸源图重试的语义）。
    /// `path` 由调用方构造（`{API_PREFIX}/series/{id}/thumbnails` 或 books 版），
    /// `min_size` 区分系列（SERIES_MIN_THUMBNAIL_SIZE）与书籍守卫
    /// （BOOK_MIN_THUMBNAIL_SIZE）。返回 Ok(None) 表示守卫跳过上传。
    async fn upload_thumbnail_inner(
        &self,
        path: String,
        thumbnail: &Image,
        selected: bool,
        min_size: u64,
    ) -> Result<Option<KomgaThumbnailDto>, MediaServerError> {
        let mut attempt = thumbnail.clone();
        'round: for scale_round in 0..=crate::image_utils::MAX_DOWNSCALE_ROUNDS {
            if min_size > attempt.bytes.len() as u64 {
                tracing::warn!(
                    "Thumbnail size {} bytes is smaller than minimum {}. Skipping thumbnail upload",
                    attempt.bytes.len(),
                    min_size
                );
                return Ok(None);
            }
            if attempt.bytes.len() as u64 > self.thumbnail_size_limit {
                if scale_round >= crate::image_utils::MAX_DOWNSCALE_ROUNDS {
                    tracing::warn!(
                        "Thumbnail size {} bytes is bigger than limit {} and cannot be downscaled further. Skipping thumbnail upload",
                        thumbnail.bytes.len(),
                        self.thumbnail_size_limit
                    );
                    return Ok(None);
                }
                match crate::image_utils::resize_towards(&attempt, self.thumbnail_size_limit) {
                    Some(next) => attempt = next,
                    None => {
                        tracing::warn!(
                            "Thumbnail size {} bytes is bigger than limit {} and cannot be decoded for downscale. Skipping thumbnail upload",
                            thumbnail.bytes.len(),
                            self.thumbnail_size_limit
                        );
                        return Ok(None);
                    }
                }
                continue 'round;
            }
            let mime = attempt
                .mime_type
                .clone()
                .unwrap_or_else(|| "image/jpeg".to_string());
            // multipart body 不可 `try_clone`：会话过期 401 时重建 form 重试一次。
            let had_session = self.has_session().await;
            let mut retried = false;
            let dto: KomgaThumbnailDto = loop {
                let part = reqwest::multipart::Part::bytes(attempt.bytes.clone())
                    .file_name("thumbnail")
                    .mime_str(&mime)
                    .map_err(|e| MediaServerError::message(format!("invalid mime: {e}")))?;
                let form = reqwest::multipart::Form::new().part("file", part);
                let response = self
                    .send(
                        self.http
                            .post(self.url(&path))
                            .query(&[("selected", selected.to_string())])
                            .multipart(form),
                    )
                    .await?;
                if response.status() == reqwest::StatusCode::UNAUTHORIZED && had_session && !retried
                {
                    retried = true;
                    continue;
                }
                let status = response.status();
                if status == reqwest::StatusCode::PAYLOAD_TOO_LARGE {
                    let body = response.text().await.unwrap_or_default();
                    if scale_round >= crate::image_utils::MAX_DOWNSCALE_ROUNDS {
                        return Err(MediaServerError::Status(status, body));
                    }
                    // 413 直接缩到 900kB 内重试（固定目标；900kB 为重编码字节波动留余量，
                    // 对齐脚本 ≥1MB 阈值）；已 ≤900kB 仍 413 说明服务器限制更小，无法再降，直接报错。
                    match crate::image_utils::resize_towards(&attempt, 900 * 1024) {
                        Some(next) if next.bytes.len() != attempt.bytes.len() => {
                            tracing::warn!(
                                "Thumbnail upload returned 413 ({} bytes), retrying with image within 1MB",
                                attempt.bytes.len()
                            );
                            attempt = next;
                            continue 'round;
                        }
                        _ => return Err(MediaServerError::Status(status, body)),
                    }
                }
                // 对齐 Kotlin：非 2xx 读取响应体报 Status 错误。
                let response = ensure_success(response).await?;
                break response.json().await?;
            };
            return Ok(Some(dto));
        }
        unreachable!("upload loop always returns")
    }

    async fn clear_session(&self) {
        self.session.lock().await.clear();
    }

    async fn store_session(&self, headers: &reqwest::header::HeaderMap) {
        self.session.lock().await.store_from_headers(headers);
    }

    /// 静态凭证头（仅建立会话时用）：`X-API-Key` 优先，否则 Basic。
    /// 同时带空 `X-Auth-Token` 请求头，请服务端经同一响应头返回会话 ID。
    fn attach_credentials(&self, builder: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        let builder = builder.header(X_AUTH_TOKEN, "");
        if let Some(api_key) = &self.api_key {
            builder.header("X-API-Key", api_key.clone())
        } else {
            let credentials = base64::Engine::encode(
                &base64::engine::general_purpose::STANDARD,
                format!("{}:{}", self.username, self.password),
            );
            builder.header(
                reqwest::header::AUTHORIZATION,
                format!("Basic {credentials}"),
            )
        }
    }

    /// 按优先级附认证头：已存 `X-Auth-Token` 会话 > 已存 cookie > 静态凭证。
    /// 有会话时不再携带静态凭证，避免服务端记新的认证活动。
    async fn attach_auth(
        &self,
        builder: reqwest::RequestBuilder,
        force_credentials: bool,
    ) -> reqwest::RequestBuilder {
        if !force_credentials {
            let session = self.session.lock().await;
            if let Some(token) = session.auth_token.clone() {
                return builder.header(X_AUTH_TOKEN, token);
            }
            if !session.cookies.is_empty() {
                let cookie = session
                    .cookies
                    .iter()
                    .map(|(k, v)| format!("{k}={v}"))
                    .collect::<Vec<_>>()
                    .join("; ");
                return builder.header(reqwest::header::COOKIE, cookie);
            }
        }
        self.attach_credentials(builder)
    }

    /// 会话感知的发送：附认证头 → 发送 → 存会话；用会话拿到 401 则清会话
    /// 并用静态凭证重试一次（`try_clone` 不可用如 multipart 时返回 401 响应，
    /// 由调用方按需重建 body 重试）。
    async fn send(
        &self,
        builder: reqwest::RequestBuilder,
    ) -> Result<reqwest::Response, MediaServerError> {
        let retry = builder.try_clone();
        let used_session = self.has_session().await;
        let response = self
            .attach_auth(builder, !used_session)
            .await
            .send()
            .await?;
        self.store_session(response.headers()).await;
        if response.status() == reqwest::StatusCode::UNAUTHORIZED && used_session {
            self.clear_session().await;
            if let Some(retry) = retry {
                let response = self.attach_auth(retry, true).await.send().await?;
                self.store_session(response.headers()).await;
                return Ok(response);
            }
        }
        Ok(response)
    }

    /// 打开 Komga 事件流（SSE，`/sse/v1/events`）。
    pub async fn events_stream(&self) -> Result<reqwest::Response, MediaServerError> {
        self.send(
            self.http
                .get(self.url("/sse/v1/events"))
                .header(reqwest::header::ACCEPT, "text/event-stream"),
        )
        .await
    }

    async fn send_json<T: for<'de> Deserialize<'de>>(
        &self,
        request: reqwest::RequestBuilder,
    ) -> Result<T, MediaServerError> {
        let response = self.send(request).await?;
        // 对齐 Kotlin：非 2xx 读取响应体报 Status 错误。
        let response = ensure_success(response).await?;
        Ok(response.json().await?)
    }

    async fn get_series_dto(&self, series_id: &str) -> Result<KomgaSeriesDto, MediaServerError> {
        self.send_json(
            self.http
                .get(self.url(&format!("{API_PREFIX}/series/{series_id}"))),
        )
        .await
    }

    async fn get_book_dto(&self, book_id: &str) -> Result<KomgaBookDto, MediaServerError> {
        self.send_json(
            self.http
                .get(self.url(&format!("{API_PREFIX}/books/{book_id}"))),
        )
        .await
    }

    fn to_series(&self, dto: &KomgaSeriesDto) -> MediaServerSeries {
        let metadata = &dto.metadata;
        MediaServerSeries {
            id: MediaServerSeriesId(dto.id.clone()),
            library_id: MediaServerLibraryId(dto.library_id.clone()),
            name: dto.name.clone(),
            books_count: dto.books_count,
            metadata: MediaServerSeriesMetadata {
                status: metadata.status.as_deref().and_then(map_komga_status),
                title: metadata.title.clone(),
                title_sort: metadata.title_sort.clone(),
                alternative_titles: metadata
                    .alternate_titles
                    .iter()
                    .map(|t| MediaServerAlternativeTitle {
                        label: t.label.clone(),
                        title: t.title.clone(),
                    })
                    .collect(),
                summary: metadata.summary.clone(),
                reading_direction: metadata
                    .reading_direction
                    .as_deref()
                    .and_then(map_komga_reading_direction),
                publisher: metadata.publisher.clone(),
                alternative_publishers: Vec::new(),
                age_rating: metadata.age_rating,
                language: metadata.language.clone(),
                genres: metadata.genres.clone(),
                tags: metadata.tags.clone(),
                total_book_count: metadata.total_book_count,
                authors: Vec::new(),
                release_year: None,
                links: metadata
                    .links
                    .iter()
                    .map(|l| WebLink {
                        label: l.label.clone(),
                        url: l.url.clone(),
                    })
                    .collect(),
                status_lock: metadata.status_lock,
                title_lock: metadata.title_lock,
                title_sort_lock: metadata.title_sort_lock,
                alternative_titles_lock: metadata.alternate_titles_lock,
                summary_lock: metadata.summary_lock,
                reading_direction_lock: metadata.reading_direction_lock,
                publisher_lock: metadata.publisher_lock,
                age_rating_lock: metadata.age_rating_lock,
                language_lock: metadata.language_lock,
                genres_lock: metadata.genres_lock,
                tags_lock: metadata.tags_lock,
                total_book_count_lock: metadata.total_book_count_lock,
                authors_lock: false,
                release_year_lock: false,
                links_lock: metadata.links_lock,
            },
            books_metadata_links: dto
                .books_metadata
                .as_ref()
                .map(|agg| {
                    agg.links
                        .iter()
                        .map(|l| WebLink {
                            label: l.label.clone(),
                            url: l.url.clone(),
                        })
                        .collect()
                })
                .unwrap_or_default(),
            url: dto.url.clone(),
            deleted: dto.deleted,
            oneshot: dto.oneshot,
        }
    }

    fn to_book(&self, dto: &KomgaBookDto) -> MediaServerBook {
        let metadata = &dto.metadata;
        // 能力探测：响应里出现 `notableEntities` 键即视为服务端支持（首个响应即缓存）。
        self.record_notable_entities_support(metadata.supports_notable_entities);
        MediaServerBook {
            id: MediaServerBookId(dto.id.clone()),
            series_id: MediaServerSeriesId(dto.series_id.clone()),
            library_id: dto.library_id.clone().map(MediaServerLibraryId),
            series_title: dto.series_title.clone(),
            name: dto.name.clone(),
            url: dto.url.clone(),
            // komga BookDto.fileName 在部分版本返回空 → 回退从 url（完整文件路径）取 file_stem
            file_name: if dto.file_name.is_empty() {
                std::path::Path::new(&dto.url)
                    .file_stem()
                    .map(|s| s.to_string_lossy().to_string())
                    .unwrap_or_default()
            } else {
                dto.file_name.clone()
            },
            number: dto.number,
            oneshot: dto.oneshot,
            metadata: MediaServerBookMetadata {
                title: metadata.title.clone(),
                summary: metadata.summary.clone(),
                number: metadata.number.clone().unwrap_or_default(),
                number_sort: Some(kotlin_float_string(metadata.number_sort)),
                release_date: metadata.release_date.clone(),
                authors: metadata
                    .authors
                    .iter()
                    .map(|a| MediaServerAuthor {
                        name: a.name.clone(),
                        role: a.role.clone(),
                    })
                    .collect(),
                tags: metadata.tags.clone(),
                isbn: metadata.isbn.clone(),
                links: metadata
                    .links
                    .iter()
                    .map(|l| WebLink {
                        label: l.label.clone(),
                        url: l.url.clone(),
                    })
                    .collect(),
                title_lock: metadata.title_lock,
                summary_lock: metadata.summary_lock,
                number_lock: metadata.number_lock,
                number_sort_lock: metadata.number_sort_lock,
                release_date_lock: metadata.release_date_lock,
                authors_lock: metadata.authors_lock,
                tags_lock: metadata.tags_lock,
                isbn_lock: metadata.isbn_lock,
                links_lock: metadata.links_lock,
                notable_entities_lock: metadata.notable_entities_lock,
            },
            deleted: dto.deleted,
        }
    }

    /// 记录服务端 notableEntities 能力（首个书籍响应即可判定；`compare_exchange` 幂等）。
    fn record_notable_entities_support(&self, supported: bool) {
        use std::sync::atomic::Ordering;
        let _ = self.notable_entities_support.compare_exchange(
            0,
            if supported { 1 } else { 2 },
            Ordering::Relaxed,
            Ordering::Relaxed,
        );
    }
}

fn map_komga_status(status: &str) -> Option<SeriesStatus> {
    match status {
        "ENDED" => Some(SeriesStatus::Ended),
        "ONGOING" => Some(SeriesStatus::Ongoing),
        "ABANDONED" => Some(SeriesStatus::Abandoned),
        "HIATUS" => Some(SeriesStatus::Hiatus),
        _ => None,
    }
}

/// 模拟 Kotlin `Float.toString()`（整数加 `.0`，其余最短表示），用于 numberSort。
fn kotlin_float_string(value: f64) -> String {
    if value.is_finite() && value == value.trunc() {
        format!("{:.1}", value)
    } else {
        value.to_string()
    }
}

fn map_komga_reading_direction(direction: &str) -> Option<ReadingDirection> {
    match direction {
        "LEFT_TO_RIGHT" => Some(ReadingDirection::LeftToRight),
        "RIGHT_TO_LEFT" => Some(ReadingDirection::RightToLeft),
        "VERTICAL" => Some(ReadingDirection::Vertical),
        "WEBTOON" => Some(ReadingDirection::Webtoon),
        _ => None,
    }
}

/// 系列元数据重置请求 —— 对应 Kotlin `seriesMetadataResetRequest`。
/// Kotlin 的 `PatchValue.None` 表示“不修改”（序列化时省略该字段），
/// 而非显式 null；只有 `Some("")` / `Some([])` 才真正清空。
/// 重置时若字段已锁定（lock=true）则不发送该字段（保持值 + 保持锁定）；
/// 未锁定字段正常重置。lock 字段本身一律不发送，Komga 现有 lock 状态不变。
/// 注意：Kotlin 原版 reset 请求发 Some(false) 会解锁所有字段，本实现为改进（用户要求尊重 lock）。
fn unless_locked<T>(locked: bool, value: Option<Option<T>>) -> Option<Option<T>> {
    if locked {
        None
    } else {
        value
    }
}

pub fn series_metadata_reset_request(
    name: &str,
    metadata: &MediaServerSeriesMetadata,
) -> KomgaSeriesMetadataUpdateRequest {
    KomgaSeriesMetadataUpdateRequest {
        status: unless_locked(
            metadata.status_lock,
            Some(Some(Some("ONGOING".to_string()))),
        ),
        title: unless_locked(metadata.title_lock, Some(Some(name.to_string()))),
        title_sort: unless_locked(metadata.title_sort_lock, Some(Some(name.to_string()))),
        alternate_titles: unless_locked(metadata.alternative_titles_lock, Some(None)),
        summary: unless_locked(metadata.summary_lock, Some(Some(String::new()))),
        publisher: unless_locked(metadata.publisher_lock, Some(Some(String::new()))),
        reading_direction: unless_locked(metadata.reading_direction_lock, Some(None)),
        age_rating: unless_locked(metadata.age_rating_lock, Some(None)),
        language: unless_locked(metadata.language_lock, Some(Some(String::new()))),
        genres: unless_locked(metadata.genres_lock, Some(Some(Vec::new()))),
        tags: unless_locked(metadata.tags_lock, Some(Some(Vec::new()))),
        total_book_count: unless_locked(metadata.total_book_count_lock, Some(None)),
        links: unless_locked(metadata.links_lock, Some(None)),
        status_lock: None,
        title_lock: None,
        title_sort_lock: None,
        alternate_titles_lock: None,
        summary_lock: None,
        publisher_lock: None,
        reading_direction_lock: None,
        age_rating_lock: None,
        language_lock: None,
        genres_lock: None,
        tags_lock: None,
        total_book_count_lock: None,
        links_lock: None,
    }
}

/// 书籍元数据重置请求 —— 对应 Kotlin `bookMetadataResetRequest`。
/// 注意：Kotlin 原版会把 number/numberSort 重置为按文件名自然排序的枚举序号（1..N），
/// 这会覆盖 Komga 现有编号（来自刮削提供方或用户手动调整），导致整个系列重排。
/// 本实现始终省略 number/numberSort 字段（尊重 lock 的同一思路），保留现有书籍顺序。
pub fn book_metadata_reset_request(
    name: &str,
    metadata: &MediaServerBookMetadata,
    include_notable_entities: bool,
) -> KomgaBookMetadataUpdateRequest {
    KomgaBookMetadataUpdateRequest {
        title: unless_locked(metadata.title_lock, Some(Some(name.to_string()))),
        summary: unless_locked(metadata.summary_lock, Some(Some(String::new()))),
        number: None,
        number_sort: None,
        release_date: unless_locked(metadata.release_date_lock, Some(None)),
        authors: unless_locked(metadata.authors_lock, Some(Some(Vec::new()))),
        tags: unless_locked(metadata.tags_lock, Some(Some(Vec::new()))),
        isbn: unless_locked(metadata.isbn_lock, Some(None)),
        links: unless_locked(metadata.links_lock, Some(Some(Vec::new()))),
        // 重置语义：服务端确认支持时才清空重要实体（旧版本收到未知字段会报错，必须省略）。
        notable_entities: if include_notable_entities {
            unless_locked(metadata.notable_entities_lock, Some(Some(Vec::new())))
        } else {
            None
        },
        title_lock: None,
        summary_lock: None,
        number_lock: None,
        number_sort_lock: None,
        release_date_lock: None,
        authors_lock: None,
        tags_lock: None,
        isbn_lock: None,
        links_lock: None,
        notable_entities_lock: None,
    }
}

/// 从内部更新模型转 Komga 系列元数据请求 —— 对应 Kotlin `toMetadataUpdateRequest`。
pub fn to_series_update_request(
    update: &MediaServerSeriesMetadataUpdate,
    alternate_title_labels: &AlternateTitleLabelsConfig,
    alternative_title_languages: &[String],
) -> KomgaSeriesMetadataUpdateRequest {
    fn patch<T>(value: Option<T>) -> PatchValue<T> {
        value.map(Some)
    }

    KomgaSeriesMetadataUpdateRequest {
        status: patch(update.status.map(|s| match s {
            SeriesStatus::Completed | SeriesStatus::Ended => Some("ENDED".to_string()),
            SeriesStatus::Ongoing => Some("ONGOING".to_string()),
            SeriesStatus::Abandoned => Some("ABANDONED".to_string()),
            SeriesStatus::Hiatus => Some("HIATUS".to_string()),
        })),
        title: patch(update.title.as_ref().map(|t| t.name.clone())),
        title_sort: patch(update.title_sort.as_ref().map(|t| t.name.clone())),
        alternate_titles: patch(update.alternative_titles.as_ref().map(|titles| {
            // 对应 Kotlin：ROMAJI/NATIVE 用类型标签；LOCALIZED 优先语言（缺省回退
            // alternateTitleLabels.localized，再回退类型标签）；null 类型且无语言 → 过滤；
            // 再按 title 去重（distinctBy { it.title }，保留首个）。
            // 增强：备用标题存在语言时尊重 alternativeSeriesTitleLanguages 配置
            //（大小写不敏感），仅写入配置内语言；缺失语言的备用标题无条件写入。
            let mut seen = std::collections::HashSet::new();
            titles
                .iter()
                .filter_map(|(name, title_type, language)| {
                    if let Some(lang) = language {
                        if !alternative_title_languages
                            .iter()
                            .any(|l| l.eq_ignore_ascii_case(lang))
                        {
                            return None;
                        }
                    }
                    let label = match title_type {
                        Some(TitleType::Romaji) => Some(
                            alternate_title_labels
                                .romaji
                                .clone()
                                .unwrap_or_else(|| TitleType::Romaji.label().to_string()),
                        ),
                        Some(TitleType::Native) => Some(
                            alternate_title_labels
                                .native
                                .clone()
                                .unwrap_or_else(|| TitleType::Native.label().to_string()),
                        ),
                        Some(TitleType::Localized) => Some(language.clone().unwrap_or_else(|| {
                            alternate_title_labels
                                .localized
                                .clone()
                                .unwrap_or_else(|| TitleType::Localized.label().to_string())
                        })),
                        None => language.clone(),
                    }?;
                    let dto = KomgaAlternateTitleDto {
                        label,
                        title: name.clone(),
                    };
                    seen.insert(dto.title.clone()).then_some(dto)
                })
                .collect::<Vec<_>>()
        })),
        summary: patch(update.summary.clone()),
        publisher: patch(update.publisher.clone()),
        reading_direction: patch(update.reading_direction.map(|d| match d {
            ReadingDirection::LeftToRight => Some("LEFT_TO_RIGHT".to_string()),
            ReadingDirection::RightToLeft => Some("RIGHT_TO_LEFT".to_string()),
            ReadingDirection::Vertical => Some("VERTICAL".to_string()),
            ReadingDirection::Webtoon => Some("WEBTOON".to_string()),
        })),
        age_rating: patch(update.age_rating.map(Some)),
        language: patch(update.language.clone()),
        genres: patch(update.genres.clone()),
        tags: patch(update.tags.clone()),
        total_book_count: patch(update.total_book_count.filter(|c| *c > 0).map(Some)),
        links: patch(update.links.as_ref().map(|links| {
            links
                .iter()
                .map(|l| KomgaWebLinkDto {
                    label: l.label.clone(),
                    url: l.url.clone(),
                })
                .collect()
        })),
        status_lock: patch(update.status_lock),
        title_lock: patch(update.title_lock),
        title_sort_lock: patch(update.title_sort_lock),
        alternate_titles_lock: patch(update.alternative_titles_lock),
        summary_lock: patch(update.summary_lock),
        publisher_lock: patch(update.publisher_lock),
        reading_direction_lock: patch(update.reading_direction_lock),
        age_rating_lock: patch(update.age_rating_lock),
        language_lock: patch(update.language_lock),
        genres_lock: patch(update.genres_lock),
        tags_lock: patch(update.tags_lock),
        total_book_count_lock: patch(update.total_book_count_lock),
        links_lock: patch(update.links_lock),
    }
}

/// 从内部更新模型转 Komga 书籍元数据请求 —— 对应 Kotlin `toKomgaMetadataUpdate`。
pub fn to_book_update_request(
    update: &MediaServerBookMetadataUpdate,
) -> KomgaBookMetadataUpdateRequest {
    fn patch<T>(value: Option<T>) -> PatchValue<T> {
        value.map(Some)
    }

    KomgaBookMetadataUpdateRequest {
        title: patch(update.title.clone()),
        summary: patch(update.summary.clone()),
        number: patch(update.number.clone()),
        number_sort: patch(update.number_sort),
        release_date: patch(update.release_date.clone().map(Some)),
        authors: patch(update.authors.as_ref().map(|authors| {
            authors
                .iter()
                .map(|a| KomgaAuthorDto {
                    name: a.name.clone(),
                    role: a.role.to_lowercase(),
                })
                .collect()
        })),
        tags: patch(update.tags.clone()),
        notable_entities: patch(update.notable_entities.as_ref().map(|entities| {
            entities
                .iter()
                .map(|e| KomgaNotableEntityDto {
                    kind: e.kind.clone(),
                    name: e.name.clone(),
                })
                .collect()
        })),
        isbn: patch(update.isbn.clone().map(Some)),
        links: patch(update.links.as_ref().map(|links| {
            links
                .iter()
                .map(|l| KomgaWebLinkDto {
                    label: l.label.clone(),
                    url: l.url.clone(),
                })
                .collect()
        })),
        title_lock: patch(update.title_lock),
        summary_lock: patch(update.summary_lock),
        number_lock: patch(update.number_lock),
        number_sort_lock: patch(update.number_sort_lock),
        release_date_lock: patch(update.release_date_lock),
        authors_lock: patch(update.authors_lock),
        tags_lock: patch(update.tags_lock),
        isbn_lock: patch(update.isbn_lock),
        links_lock: patch(update.links_lock),
        notable_entities_lock: patch(update.notable_entities_lock),
    }
}

#[async_trait::async_trait]
impl MediaServerClient for KomgaClient {
    async fn get_series(
        &self,
        series_id: &MediaServerSeriesId,
    ) -> Result<MediaServerSeries, MediaServerError> {
        let dto = self.get_series_dto(&series_id.0).await?;
        Ok(self.to_series(&dto))
    }

    async fn get_series_page(
        &self,
        library_id: &MediaServerLibraryId,
        page_number: i32,
    ) -> Result<Page<MediaServerSeries>, MediaServerError> {
        // Komga ≥1.19：GET /api/v1/series 已废弃，改用 POST /api/v1/series/list
        // （Kotlin komga-client 同款）。分页在 query，过滤条件在 body，wire 对齐
        // komga-client 的 sealed 序列化（AllOfSeries 包装 + type 判别）：
        // {"condition":{"type":"AllOfSeries","allOf":[{"type":"LibraryId",
        //   "libraryId":{"operator":"is","value":<id>}}]}}
        // Rust 扩展：固定按 lastModified 倒序（分页稳定，最新修改的系列优先处理）。
        let page_index = (page_number - 1).max(0);
        let page_index_str = page_index.to_string();
        let body = serde_json::json!({
            "condition": {
                "type": "AllOfSeries",
                "allOf": [
                    {
                        "type": "LibraryId",
                        "libraryId": {
                            "operator": "is",
                            "value": library_id.0
                        }
                    }
                ]
            }
        });
        let response = self
            .send(
                self.http
                    .post(self.url(&format!("{API_PREFIX}/series/list")))
                    .query(&[
                        ("page", page_index_str.as_str()),
                        ("size", "500"),
                        ("sort", "lastModified,desc"),
                    ])
                    .json(&body),
            )
            .await?;
        // 对齐 Kotlin：非 2xx 读取响应体报 Status 错误。
        let response = ensure_success(response).await?;
        let page: KomgaPage<KomgaSeriesDto> = response.json().await?;
        Ok(Page {
            content: page.content.iter().map(|dto| self.to_series(dto)).collect(),
            page_number: page.number,
            total_elements: page.total_elements,
            total_pages: page.total_pages,
        })
    }

    async fn get_series_thumbnail(
        &self,
        series_id: &MediaServerSeriesId,
    ) -> Result<Option<Image>, MediaServerError> {
        // Kotlin `runCatching { getDefaultThumbnail() }.getOrNull()`：任何失败都返回 null。
        match self
            .send(
                self.http
                    .get(self.url(&format!("{API_PREFIX}/series/{}/thumbnail", series_id.0))),
            )
            .await
        {
            Ok(response) if response.status().is_success() => {
                let bytes = response.bytes().await?;
                Ok(Some(Image::new(bytes.to_vec(), None)))
            }
            _ => Ok(None),
        }
    }

    async fn get_series_thumbnails(
        &self,
        series_id: &MediaServerSeriesId,
    ) -> Result<Vec<MediaServerSeriesThumbnail>, MediaServerError> {
        let thumbnails: Vec<KomgaThumbnailDto> = self
            .send_json(
                self.http
                    .get(self.url(&format!("{API_PREFIX}/series/{}/thumbnails", series_id.0))),
            )
            .await?;
        Ok(thumbnails
            .into_iter()
            .map(|t| MediaServerSeriesThumbnail {
                id: MediaServerThumbnailId(t.id),
                series_id: MediaServerSeriesId(t.series_id.unwrap_or_else(|| series_id.0.clone())),
                r#type: t.r#type,
                selected: t.selected,
                file_size: t.file_size,
            })
            .collect())
    }

    async fn get_book(
        &self,
        book_id: &MediaServerBookId,
    ) -> Result<MediaServerBook, MediaServerError> {
        let dto = self.get_book_dto(&book_id.0).await?;
        Ok(self.to_book(&dto))
    }

    async fn get_books(
        &self,
        series_id: &MediaServerSeriesId,
    ) -> Result<Vec<MediaServerBook>, MediaServerError> {
        // Komga ≥1.19：GET /api/v1/books 与 GET /api/v1/series/{id}/books 均已废弃，
        // 改用 POST /api/v1/books/list（Kotlin komga-client 同款）。分页在 query，
        // 过滤条件在 body，wire 对齐 komga-client 的 sealed 序列化
        // （AllOfBook 包装 + type 判别）：
        // {"condition":{"type":"AllOfBook","allOf":[{"type":"SeriesId",
        //   "seriesId":{"operator":"is","value":<id>}}]}}
        let mut all = Vec::new();
        let mut page_index = 0;
        loop {
            let page_index_str = page_index.to_string();
            let body = serde_json::json!({
                "condition": {
                    "type": "AllOfBook",
                    "allOf": [
                        {
                            "type": "SeriesId",
                            "seriesId": {
                                "operator": "is",
                                "value": series_id.0
                            }
                        }
                    ]
                }
            });
            let response = self
                .send(
                    self.http
                        .post(self.url(&format!("{API_PREFIX}/books/list")))
                        .query(&[("page", page_index_str.as_str()), ("size", "500")])
                        .json(&body),
                )
                .await?;
            // 对齐 Kotlin：非 2xx 读取响应体报 Status 错误。
            let response = ensure_success(response).await?;
            let page: KomgaPage<KomgaBookDto> = response.json().await?;
            all.extend(page.content.iter().map(|dto| self.to_book(dto)));
            if page.number >= page.total_pages - 1 {
                break;
            }
            page_index += 1;
        }
        Ok(all)
    }

    async fn get_book_thumbnails(
        &self,
        book_id: &MediaServerBookId,
    ) -> Result<Vec<MediaServerBookThumbnail>, MediaServerError> {
        let thumbnails: Vec<KomgaThumbnailDto> = self
            .send_json(
                self.http
                    .get(self.url(&format!("{API_PREFIX}/books/{}/thumbnails", book_id.0))),
            )
            .await?;
        Ok(thumbnails
            .into_iter()
            .map(|t| MediaServerBookThumbnail {
                id: MediaServerThumbnailId(t.id),
                book_id: MediaServerBookId(t.book_id.unwrap_or_else(|| book_id.0.clone())),
                r#type: t.r#type,
                selected: t.selected,
                file_size: t.file_size,
            })
            .collect())
    }

    async fn get_book_thumbnail(
        &self,
        book_id: &MediaServerBookId,
    ) -> Result<Option<Image>, MediaServerError> {
        // Kotlin `runCatching { getDefaultThumbnail() }.getOrNull()`：任何失败都返回 null。
        match self
            .send(
                self.http
                    .get(self.url(&format!("{API_PREFIX}/books/{}/thumbnail", book_id.0))),
            )
            .await
        {
            Ok(response) if response.status().is_success() => {
                let bytes = response.bytes().await?;
                Ok(Some(Image::new(bytes.to_vec(), None)))
            }
            _ => Ok(None),
        }
    }

    async fn get_library(
        &self,
        library_id: &MediaServerLibraryId,
    ) -> Result<MediaServerLibrary, MediaServerError> {
        let dto: KomgaLibraryDto = self
            .send_json(
                self.http
                    .get(self.url(&format!("{API_PREFIX}/libraries/{}", library_id.0))),
            )
            .await?;
        Ok(MediaServerLibrary {
            id: MediaServerLibraryId(dto.id),
            name: dto.name,
            roots: vec![dto.root],
        })
    }

    async fn get_libraries(&self) -> Result<Vec<MediaServerLibrary>, MediaServerError> {
        let dtos: Vec<KomgaLibraryDto> = self
            .send_json(self.http.get(self.url(&format!("{API_PREFIX}/libraries"))))
            .await?;
        Ok(dtos
            .into_iter()
            .map(|dto| MediaServerLibrary {
                id: MediaServerLibraryId(dto.id),
                name: dto.name,
                roots: vec![dto.root],
            })
            .collect())
    }

    async fn get_collections(&self) -> Result<Vec<MediaServerCollection>, MediaServerError> {
        let page: KomgaPage<KomgaCollectionDto> = self
            .send_json(
                self.http
                    .get(self.url(&format!("{API_PREFIX}/collections")))
                    .query(&[("unpaged", "true")]),
            )
            .await?;
        Ok(page
            .content
            .into_iter()
            .map(|dto| MediaServerCollection {
                id: dto.id,
                name: dto.name,
                series_ids: dto.series_ids,
            })
            .collect())
    }

    async fn create_collection(
        &self,
        name: &str,
        series_ids: &[String],
    ) -> Result<MediaServerCollection, MediaServerError> {
        let body = serde_json::json!({
            "name": name,
            "seriesIds": series_ids,
            "ordered": false,
        });
        let dto: KomgaCollectionDto = self
            .send_json(
                self.http
                    .post(self.url(&format!("{API_PREFIX}/collections")))
                    .json(&body),
            )
            .await?;
        Ok(MediaServerCollection {
            id: dto.id,
            name: dto.name,
            series_ids: dto.series_ids,
        })
    }

    async fn update_collection_series(
        &self,
        collection_id: &str,
        series_ids: &[String],
    ) -> Result<(), MediaServerError> {
        let body = serde_json::json!({ "seriesIds": series_ids });
        let response = self
            .send(
                self.http
                    .patch(self.url(&format!("{API_PREFIX}/collections/{collection_id}")))
                    .json(&body),
            )
            .await?;
        // 对齐 Kotlin：非 2xx 读取响应体报 Status 错误。
        ensure_success(response).await?;
        Ok(())
    }

    async fn update_series_metadata(
        &self,
        series_id: &MediaServerSeriesId,
        metadata: &MediaServerSeriesMetadataUpdate,
    ) -> Result<(), MediaServerError> {
        let request = to_series_update_request(
            metadata,
            &self.alternate_title_labels,
            &self.alternative_title_languages,
        );
        let response = self
            .send(
                self.http
                    .patch(self.url(&format!("{API_PREFIX}/series/{}/metadata", series_id.0)))
                    .json(&request),
            )
            .await?;
        // 对齐 Kotlin：非 2xx 读取响应体报 Status 错误。
        ensure_success(response).await?;
        Ok(())
    }

    async fn delete_series_thumbnail(
        &self,
        series_id: &MediaServerSeriesId,
        thumbnail_id: &MediaServerThumbnailId,
    ) -> Result<(), MediaServerError> {
        let response = self
            .send(self.http.delete(self.url(&format!(
                "{API_PREFIX}/series/{}/thumbnails/{}",
                series_id.0, thumbnail_id.0
            ))))
            .await?;
        // 对齐 Kotlin：非 2xx 读取响应体报 Status 错误。
        ensure_success(response).await?;
        Ok(())
    }

    async fn supports_notable_entities(&self, series_id: &MediaServerSeriesId) -> bool {
        use std::sync::atomic::Ordering;
        match self.notable_entities_support.load(Ordering::Relaxed) {
            1 => true,
            2 => false,
            // 未知：拉一次书籍列表（`to_book` 会记录能力），随后按缓存判定。
            _ => {
                if self.get_books(series_id).await.is_err() {
                    return false;
                }
                self.notable_entities_support.load(Ordering::Relaxed) == 1
            }
        }
    }

    async fn update_book_metadata(
        &self,
        book_id: &MediaServerBookId,
        metadata: &MediaServerBookMetadataUpdate,
    ) -> Result<(), MediaServerError> {
        let request = to_book_update_request(metadata);
        let response = self
            .send(
                self.http
                    .patch(self.url(&format!("{API_PREFIX}/books/{}/metadata", book_id.0)))
                    .json(&request),
            )
            .await?;
        // 对齐 Kotlin：非 2xx 读取响应体报 Status 错误。
        ensure_success(response).await?;
        Ok(())
    }

    async fn delete_book_thumbnail(
        &self,
        book_id: &MediaServerBookId,
        thumbnail_id: &MediaServerThumbnailId,
    ) -> Result<(), MediaServerError> {
        let response = self
            .send(self.http.delete(self.url(&format!(
                "{API_PREFIX}/books/{}/thumbnails/{}",
                book_id.0, thumbnail_id.0
            ))))
            .await?;
        // 对齐 Kotlin：非 2xx 读取响应体报 Status 错误。
        ensure_success(response).await?;
        Ok(())
    }

    async fn reset_book_metadata(&self, book: &MediaServerBook) -> Result<(), MediaServerError> {
        // 能力探测结果未知/不支持时省略 notableEntities（旧 Komga 收到未知字段会 400）。
        let include_notable_entities = self
            .notable_entities_support
            .load(std::sync::atomic::Ordering::Relaxed)
            == 1;
        let request =
            book_metadata_reset_request(&book.name, &book.metadata, include_notable_entities);
        let response = self
            .send(
                self.http
                    .patch(self.url(&format!("{API_PREFIX}/books/{}/metadata", book.id.0)))
                    .json(&request),
            )
            .await?;
        // 对齐 Kotlin：非 2xx 读取响应体报 Status 错误。
        ensure_success(response).await?;
        Ok(())
    }

    async fn reset_series_metadata(
        &self,
        series: &MediaServerSeries,
    ) -> Result<(), MediaServerError> {
        let request = series_metadata_reset_request(&series.name, &series.metadata);
        let response = self
            .send(
                self.http
                    .patch(self.url(&format!("{API_PREFIX}/series/{}/metadata", series.id.0)))
                    .json(&request),
            )
            .await?;
        // 对齐 Kotlin：非 2xx 读取响应体报 Status 错误。
        ensure_success(response).await?;
        Ok(())
    }

    async fn upload_series_thumbnail(
        &self,
        series_id: &MediaServerSeriesId,
        thumbnail: &Image,
        selected: bool,
        _lock: bool,
    ) -> Result<Option<MediaServerSeriesThumbnail>, MediaServerError> {
        let Some(dto) = self
            .upload_thumbnail_inner(
                format!("{API_PREFIX}/series/{}/thumbnails", series_id.0),
                thumbnail,
                selected,
                crate::image_utils::SERIES_MIN_THUMBNAIL_SIZE,
            )
            .await?
        else {
            return Ok(None);
        };
        Ok(Some(MediaServerSeriesThumbnail {
            id: MediaServerThumbnailId(dto.id),
            series_id: MediaServerSeriesId(dto.series_id.unwrap_or_else(|| series_id.0.clone())),
            r#type: dto.r#type,
            selected: dto.selected,
            file_size: dto.file_size,
        }))
    }

    async fn upload_book_thumbnail(
        &self,
        book_id: &MediaServerBookId,
        thumbnail: &Image,
        selected: bool,
        _lock: bool,
    ) -> Result<Option<MediaServerBookThumbnail>, MediaServerError> {
        let Some(dto) = self
            .upload_thumbnail_inner(
                format!("{API_PREFIX}/books/{}/thumbnails", book_id.0),
                thumbnail,
                selected,
                crate::image_utils::BOOK_MIN_THUMBNAIL_SIZE,
            )
            .await?
        else {
            return Ok(None);
        };
        Ok(Some(MediaServerBookThumbnail {
            id: MediaServerThumbnailId(dto.id),
            book_id: MediaServerBookId(dto.book_id.unwrap_or_else(|| book_id.0.clone())),
            r#type: dto.r#type,
            selected: dto.selected,
            file_size: dto.file_size,
        }))
    }

    async fn refresh_metadata(
        &self,
        _library_id: &MediaServerLibraryId,
        series_id: &MediaServerSeriesId,
    ) -> Result<(), MediaServerError> {
        let response = self
            .send(
                self.http
                    .post(self.url(&format!("{API_PREFIX}/series/{}/analyze", series_id.0))),
            )
            .await?;
        // 对齐 Kotlin：非 2xx 读取响应体报 Status 错误。
        ensure_success(response).await?;
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Komga 事件（SSE）—— 对应 `KomgaEventHandler.kt`
// ---------------------------------------------------------------------------

/// Komga SSE 事件解析（`/sse/v1/events`）。
#[derive(Debug, Clone)]
pub enum KomgaEvent {
    SeriesAdded {
        series_id: String,
        library_id: String,
    },
    SeriesChanged {
        series_id: String,
        library_id: String,
    },
    SeriesDeleted {
        series_id: String,
        library_id: String,
    },
    BookAdded {
        book_id: String,
        series_id: String,
        library_id: String,
    },
    BookChanged {
        book_id: String,
        series_id: String,
        library_id: String,
    },
    BookDeleted {
        book_id: String,
        series_id: String,
        library_id: String,
    },
    TaskQueueStatus {
        count: i64,
    },
    Other {
        r#type: String,
        data: String,
    },
}

impl KomgaEvent {
    /// 从 SSE 原始行解析事件（`event: type\ndata: json`）。
    pub fn parse(event_type: &str, data: &str) -> KomgaEvent {
        match event_type {
            "SeriesAdded" | "SeriesChanged" | "SeriesDeleted" => {
                if let Ok(value) = serde_json::from_str::<serde_json::Value>(data) {
                    let series_id = value
                        .pointer("/seriesId")
                        .and_then(|v| v.as_str())
                        .unwrap_or_default()
                        .to_string();
                    let library_id = value
                        .pointer("/libraryId")
                        .and_then(|v| v.as_str())
                        .unwrap_or_default()
                        .to_string();
                    return match event_type {
                        "SeriesAdded" => KomgaEvent::SeriesAdded {
                            series_id,
                            library_id,
                        },
                        "SeriesChanged" => KomgaEvent::SeriesChanged {
                            series_id,
                            library_id,
                        },
                        _ => KomgaEvent::SeriesDeleted {
                            series_id,
                            library_id,
                        },
                    };
                }
                KomgaEvent::Other {
                    r#type: event_type.to_string(),
                    data: data.to_string(),
                }
            }
            "BookAdded" | "BookChanged" | "BookDeleted" => {
                if let Ok(value) = serde_json::from_str::<serde_json::Value>(data) {
                    let book_id = value
                        .pointer("/bookId")
                        .and_then(|v| v.as_str())
                        .unwrap_or_default()
                        .to_string();
                    let series_id = value
                        .pointer("/seriesId")
                        .and_then(|v| v.as_str())
                        .unwrap_or_default()
                        .to_string();
                    let library_id = value
                        .pointer("/libraryId")
                        .and_then(|v| v.as_str())
                        .unwrap_or_default()
                        .to_string();
                    return match event_type {
                        "BookAdded" => KomgaEvent::BookAdded {
                            book_id,
                            series_id,
                            library_id,
                        },
                        "BookChanged" => KomgaEvent::BookChanged {
                            book_id,
                            series_id,
                            library_id,
                        },
                        _ => KomgaEvent::BookDeleted {
                            book_id,
                            series_id,
                            library_id,
                        },
                    };
                }
                KomgaEvent::Other {
                    r#type: event_type.to_string(),
                    data: data.to_string(),
                }
            }
            "TaskQueueStatus" => {
                if let Ok(value) = serde_json::from_str::<serde_json::Value>(data) {
                    let count = value
                        .pointer("/count")
                        .and_then(|v| v.as_i64())
                        .unwrap_or(0);
                    return KomgaEvent::TaskQueueStatus { count };
                }
                KomgaEvent::Other {
                    r#type: event_type.to_string(),
                    data: data.to_string(),
                }
            }
            _ => KomgaEvent::Other {
                r#type: event_type.to_string(),
                data: data.to_string(),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn json(value: impl Serialize) -> serde_json::Value {
        serde_json::to_value(value).unwrap()
    }

    fn update_request(
        update: &MediaServerSeriesMetadataUpdate,
    ) -> KomgaSeriesMetadataUpdateRequest {
        to_series_update_request(
            update,
            &AlternateTitleLabelsConfig::default(),
            &["en".to_string(), "ja".to_string(), "ja-ro".to_string()],
        )
    }

    fn series_update_base() -> MediaServerSeriesMetadataUpdate {
        MediaServerSeriesMetadataUpdate {
            status: None,
            title: None,
            title_sort: None,
            alternative_titles: None,
            summary: None,
            publisher: None,
            alternative_publishers: None,
            reading_direction: None,
            age_rating: None,
            language: None,
            genres: None,
            tags: None,
            total_book_count: None,
            authors: None,
            release_year: None,
            links: None,
            status_lock: None,
            title_lock: None,
            title_sort_lock: None,
            alternative_titles_lock: None,
            summary_lock: None,
            publisher_lock: None,
            reading_direction_lock: None,
            age_rating_lock: None,
            language_lock: None,
            genres_lock: None,
            tags_lock: None,
            total_book_count_lock: None,
            links_lock: None,
        }
    }

    fn book_update_base() -> MediaServerBookMetadataUpdate {
        MediaServerBookMetadataUpdate {
            title: None,
            summary: None,
            release_date: None,
            authors: None,
            tags: None,
            isbn: None,
            links: None,
            number: None,
            number_sort: None,
            notable_entities: None,
            title_lock: None,
            summary_lock: None,
            number_lock: None,
            number_sort_lock: None,
            release_date_lock: None,
            authors_lock: None,
            tags_lock: None,
            isbn_lock: None,
            links_lock: None,
            notable_entities_lock: None,
        }
    }

    // ---------- reset 请求：Kotlin PatchValue.None → JSON null → Komga 清空字段 ----------

    #[test]
    fn series_reset_request_omits_none_fields() {
        let req = series_metadata_reset_request("My Series", &MediaServerSeriesMetadata::default());
        let v = json(&req);
        // 显式设置/清空的字段必须存在（全部未锁定时）
        assert_eq!(v["status"], "ONGOING");
        assert_eq!(v["title"], "My Series");
        assert_eq!(v["titleSort"], "My Series");
        assert_eq!(v["summary"], "");
        assert_eq!(v["publisher"], "");
        assert_eq!(v["language"], "");
        assert_eq!(v["genres"], serde_json::json!([]));
        assert_eq!(v["tags"], serde_json::json!([]));
        // lock 字段全部省略：尊重 Komga 现有 lock（锁定字段保持锁定、值不被重置）。
        // 注意：Kotlin 原版发 Some(false) 会解锁所有字段，本实现为改进（用户要求尊重 lock）。
        for key in [
            "statusLock",
            "titleLock",
            "titleSortLock",
            "alternateTitlesLock",
            "summaryLock",
            "publisherLock",
            "readingDirectionLock",
            "ageRatingLock",
            "languageLock",
            "genresLock",
            "tagsLock",
            "totalBookCountLock",
            "linksLock",
        ] {
            assert!(
                v.get(key).is_none(),
                "field {key} should be omitted (respect existing lock), got {:?}",
                v.get(key)
            );
        }
        // PatchValue.None（Kotlin）→ JSON null → Komga 清空字段（对齐 Kotlin seriesMetadataResetRequest）
        for key in [
            "alternateTitles",
            "readingDirection",
            "ageRating",
            "totalBookCount",
            "links",
        ] {
            assert_eq!(
                v.get(key),
                Some(&serde_json::Value::Null),
                "field {key} should be null (clear), got {:?}",
                v.get(key)
            );
        }
    }

    #[test]
    fn series_reset_request_skips_locked_fields() {
        // 锁定 title + summary：对应字段不发送（保持值），其余正常重置
        let mut md = MediaServerSeriesMetadata::default();
        md.title_lock = true;
        md.summary_lock = true;
        let req = series_metadata_reset_request("My Series", &md);
        let v = json(&req);
        assert!(v.get("title").is_none(), "locked title must be omitted");
        assert!(v.get("summary").is_none(), "locked summary must be omitted");
        assert_eq!(v["status"], "ONGOING");
        assert_eq!(v["titleSort"], "My Series");
        assert_eq!(v["publisher"], "");
        assert!(v.get("titleLock").is_none(), "lock fields always omitted");
    }

    #[test]
    fn book_reset_request_skips_locked_fields() {
        let mut md = MediaServerBookMetadata::default();
        md.title_lock = true;
        let req = book_metadata_reset_request("My Book", &md, false);
        let v = json(&req);
        assert!(v.get("title").is_none(), "locked title must be omitted");
        assert_eq!(v["summary"], "");
        assert_eq!(v["authors"], serde_json::json!([]));
        assert!(v.get("titleLock").is_none(), "lock fields always omitted");
    }

    #[test]
    fn book_reset_request_omits_none_fields() {
        let req =
            book_metadata_reset_request("Chapter 1", &MediaServerBookMetadata::default(), false);
        let v = json(&req);
        assert_eq!(v["title"], "Chapter 1");
        assert_eq!(v["summary"], "");
        assert_eq!(v["authors"], serde_json::json!([]));
        assert_eq!(v["tags"], serde_json::json!([]));
        assert_eq!(v["links"], serde_json::json!([]));
        for key in ["releaseDate", "isbn"] {
            assert_eq!(
                v.get(key),
                Some(&serde_json::Value::Null),
                "field {key} should be null (clear), got {:?}",
                v.get(key)
            );
        }
        // number/numberSort 一律省略：重置不重排书籍，保留 Komga 现有编号与顺序
        //（有意偏离 Kotlin 原版按文件名重编号的行为）。
        assert!(
            v.get("number").is_none(),
            "number must be omitted to preserve book order"
        );
        assert!(
            v.get("numberSort").is_none(),
            "numberSort must be omitted to preserve book order"
        );
    }

    // ---------- 更新请求 ----------

    #[test]
    fn alternate_title_labels_config_maps_labels() {
        let labels = AlternateTitleLabelsConfig {
            romaji: Some("罗马音".to_string()),
            native: Some("原名".to_string()),
            localized: Some("别名".to_string()),
        };
        let update = MediaServerSeriesMetadataUpdate {
            alternative_titles: Some(vec![
                ("soredemo".to_string(), Some(TitleType::Romaji), None),
                ("それでも".to_string(), Some(TitleType::Native), None),
                (
                    "Soredemo".to_string(),
                    Some(TitleType::Localized),
                    Some("en".to_string()),
                ),
                ("無言語".to_string(), Some(TitleType::Localized), None),
                (
                    "中文名".to_string(),
                    Some(TitleType::Localized),
                    Some("zh".to_string()),
                ),
            ]),
            ..series_update_base()
        };
        let v = json(&to_series_update_request(
            &update,
            &labels,
            &["en".to_string(), "ja".to_string(), "ja-ro".to_string()],
        ));
        let titles = v["alternateTitles"].as_array().unwrap();
        let pairs: Vec<(String, String)> = titles
            .iter()
            .map(|t| {
                (
                    t["label"].as_str().unwrap().to_string(),
                    t["title"].as_str().unwrap().to_string(),
                )
            })
            .collect();
        assert_eq!(
            pairs,
            vec![
                ("罗马音".to_string(), "soredemo".to_string()),
                ("原名".to_string(), "それでも".to_string()),
                // LOCALIZED 优先语言（对齐 Kotlin language ?: type.label），
                // 配置的 localized 标签仅在语言缺失时兜底
                ("en".to_string(), "Soredemo".to_string()),
                ("别名".to_string(), "無言語".to_string()),
            ]
        );
    }

    #[test]
    fn series_update_request_status_mapping() {
        let req = update_request(&MediaServerSeriesMetadataUpdate {
            status: Some(SeriesStatus::Completed),
            ..series_update_base()
        });
        assert_eq!(json(&req)["status"], "ENDED");

        let req2 = update_request(&MediaServerSeriesMetadataUpdate {
            status: Some(SeriesStatus::Ended),
            ..series_update_base()
        });
        assert_eq!(json(&req2)["status"], "ENDED");

        let req3 = update_request(&MediaServerSeriesMetadataUpdate {
            status: Some(SeriesStatus::Hiatus),
            ..series_update_base()
        });
        assert_eq!(json(&req3)["status"], "HIATUS");
    }

    #[test]
    fn series_update_request_omits_null_fields() {
        let req = update_request(&series_update_base());
        let v = json(&req);
        for key in [
            "status",
            "title",
            "titleSort",
            "alternateTitles",
            "summary",
            "readingDirection",
            "ageRating",
            "links",
        ] {
            assert!(
                v.get(key).is_none(),
                "field {key} should be omitted when null, got {:?}",
                v.get(key)
            );
        }
    }

    #[test]
    fn alternate_titles_mapping_matches_kotlin() {
        // ROMAJI/NATIVE → type.label；LOCALIZED → language 或 type.label；null 类型无语言 → 过滤；按 title 去重
        // 语言过滤：有语言的备用标题仅写入 alternativeSeriesTitleLanguages（en/ja/ja-ro）内的
        //（"dropped-language" fr 不在配置内 → 过滤；"kept-with-language" ja 在配置内 → 保留）。
        let update = MediaServerSeriesMetadataUpdate {
            alternative_titles: Some(vec![
                ("soredemo".to_string(), Some(TitleType::Romaji), None),
                (
                    "Soredemo".to_string(),
                    Some(TitleType::Localized),
                    Some("en".to_string()),
                ),
                ("それでも".to_string(), Some(TitleType::Native), None),
                ("dropped-no-language".to_string(), None, None),
                (
                    "kept-with-language".to_string(),
                    None,
                    Some("ja".to_string()),
                ),
                ("dropped-language".to_string(), None, Some("fr".to_string())),
                ("soredemo".to_string(), Some(TitleType::Romaji), None), // 与第一条 title 相同 → 去重
            ]),
            ..series_update_base()
        };
        let v = json(&update_request(&update));
        let titles = v["alternateTitles"].as_array().unwrap();
        let pairs: Vec<(String, String)> = titles
            .iter()
            .map(|t| {
                (
                    t["label"].as_str().unwrap().to_string(),
                    t["title"].as_str().unwrap().to_string(),
                )
            })
            .collect();
        assert_eq!(
            pairs,
            vec![
                ("Romaji".to_string(), "soredemo".to_string()),
                ("en".to_string(), "Soredemo".to_string()),
                ("Native".to_string(), "それでも".to_string()),
                ("ja".to_string(), "kept-with-language".to_string()),
            ]
        );
    }

    #[test]
    fn book_update_request_maps_fields() {
        let req = to_book_update_request(&MediaServerBookMetadataUpdate {
            title: Some("Renamed".to_string()),
            number_sort: Some(12.5),
            authors: Some(vec![MediaServerAuthor {
                name: "Author".to_string(),
                role: "Writer".to_string(),
            }]),
            ..book_update_base()
        });
        let v = json(&req);
        assert_eq!(v["title"], "Renamed");
        assert_eq!(v["numberSort"], 12.5);
        assert_eq!(v["authors"][0]["name"], "Author");
        // Komga 标准 AuthorRole 序列化为小写（writer/penciller/...）；大写枚举名会被存为自定义角色
        assert_eq!(v["authors"][0]["role"], "writer");
        assert!(v.get("releaseDate").is_none());
        // 未设置 notableEntities → 字段省略（旧版 Komga 不接受未知字段）
        assert!(v.get("notableEntities").is_none());
    }

    /// notableEntities 与锁字段的序列化（camelCase + 空数组清空语义）。
    #[test]
    fn book_update_request_maps_notable_entities() {
        let req = to_book_update_request(&MediaServerBookMetadataUpdate {
            notable_entities: Some(vec![MediaServerNotableEntity {
                kind: "女性".to_string(),
                name: "肛门".to_string(),
            }]),
            notable_entities_lock: Some(false),
            ..book_update_base()
        });
        let v = json(&req);
        assert_eq!(v["notableEntities"][0]["kind"], "女性");
        assert_eq!(v["notableEntities"][0]["name"], "肛门");
        assert_eq!(v["notableEntitiesLock"], false);

        let req = to_book_update_request(&MediaServerBookMetadataUpdate {
            notable_entities: Some(Vec::new()),
            ..book_update_base()
        });
        assert_eq!(json(&req)["notableEntities"], serde_json::json!([]));
    }

    /// 重置请求：仅在服务端确认支持时才带 notableEntities（旧版本省略，避免未知字段报错）。
    #[test]
    fn book_reset_request_notable_entities_gated() {
        let md = MediaServerBookMetadata::default();
        let v = json(&book_metadata_reset_request("B", &md, false));
        assert!(v.get("notableEntities").is_none());
        let v = json(&book_metadata_reset_request("B", &md, true));
        assert_eq!(v["notableEntities"], serde_json::json!([]));
        let locked = MediaServerBookMetadata {
            notable_entities_lock: true,
            ..Default::default()
        };
        let v = json(&book_metadata_reset_request("B", &locked, true));
        assert!(v.get("notableEntities").is_none(), "locked must be omitted");
    }

    // ---------- numberSort 反序列化与 Kotlin Float.toString ----------

    /// 书籍 metadata JSON（`extra` 追加字段，用于 notableEntities 能力探测用例）。
    fn book_metadata_json(extra: &str) -> String {
        format!(
            r#"{{"title":"t","titleLock":false,"summary":"","summaryLock":false,"number":null,"numberLock":false,"numberSort":12.5,"numberSortLock":false,"releaseDate":null,"releaseDateLock":false,"authors":[],"authorsLock":false,"tags":[],"tagsLock":false,"isbn":null,"isbnLock":false,"links":[],"linksLock":false{extra}}}"#
        )
    }

    #[test]
    fn book_dto_number_sort_deserializes_number() {
        let dto: KomgaBookMetadataDto = serde_json::from_str(&book_metadata_json("")).unwrap();
        assert_eq!(dto.number_sort, 12.5);
    }

    /// 能力探测：旧版 Komga 无 `notableEntities` 键 → false；≥1.29 有该键（空数组也算）→ true。
    #[test]
    fn book_dto_detects_notable_entities_support() {
        let dto: KomgaBookMetadataDto = serde_json::from_str(&book_metadata_json("")).unwrap();
        assert!(!dto.supports_notable_entities);
        assert!(!dto.notable_entities_lock);

        let dto: KomgaBookMetadataDto = serde_json::from_str(&book_metadata_json(
            r#","notableEntities":[{"kind":"female","name":"x"}],"notableEntitiesLock":true"#,
        ))
        .unwrap();
        assert!(dto.supports_notable_entities);
        assert!(dto.notable_entities_lock);

        // 键存在但值为 null（代理/中间版本）→ 也算支持，只是内容为空
        let dto: KomgaBookMetadataDto =
            serde_json::from_str(&book_metadata_json(r#","notableEntities":null"#)).unwrap();
        assert!(dto.supports_notable_entities);

        // 键名大小写不符（非 camelCase 契约）→ 视为不支持
        let dto: KomgaBookMetadataDto =
            serde_json::from_str(&book_metadata_json(r#","NotableEntities":[]"#)).unwrap();
        assert!(!dto.supports_notable_entities);
    }

    /// 能力探测结果按客户端实例缓存：首个响应即锁定，后续相反的响应不覆盖。
    #[test]
    fn to_book_records_notable_entities_support_once() {
        use std::sync::atomic::Ordering;
        let client = session_test_client("");
        let book_dto = |extra: &str| -> KomgaBookDto {
            serde_json::from_str(&format!(
                r#"{{"id":"b1","seriesId":"s1","seriesTitle":"S","libraryId":"l1","name":"n","url":"/n.cbz","fileName":"n","number":1,"oneshot":false,"deleted":false,"metadata":{}}}"#,
                book_metadata_json(extra)
            ))
            .unwrap()
        };
        let _ = client.to_book(&book_dto(
            r#","notableEntities":[{"kind":"female","name":"x"}]"#,
        ));
        assert_eq!(client.notable_entities_support.load(Ordering::Relaxed), 1);
        let _ = client.to_book(&book_dto(""));
        assert_eq!(client.notable_entities_support.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn kotlin_float_string_matches_kotlin() {
        assert_eq!(kotlin_float_string(12.0), "12.0");
        assert_eq!(kotlin_float_string(12.5), "12.5");
        assert_eq!(kotlin_float_string(0.0), "0.0");
        assert_eq!(kotlin_float_string(100.0), "100.0");
    }

    // ---------- Komga SSE 事件解析 ----------

    #[test]
    fn parse_book_added_event() {
        let event = KomgaEvent::parse(
            "BookAdded",
            r#"{"bookId":"b1","seriesId":"s1","libraryId":"l1","title":"x"}"#,
        );
        match event {
            KomgaEvent::BookAdded {
                book_id,
                series_id,
                library_id,
            } => {
                assert_eq!(book_id, "b1");
                assert_eq!(series_id, "s1");
                assert_eq!(library_id, "l1");
            }
            other => panic!("unexpected: {other:?}"),
        }
    }

    #[test]
    fn parse_task_queue_status() {
        let event = KomgaEvent::parse("TaskQueueStatus", r#"{"count":3}"#);
        match event {
            KomgaEvent::TaskQueueStatus { count } => assert_eq!(count, 3),
            other => panic!("unexpected: {other:?}"),
        }
    }

    #[test]
    fn parse_series_changed_event() {
        let event = KomgaEvent::parse("SeriesChanged", r#"{"seriesId":"s1","libraryId":"l1"}"#);
        match event {
            KomgaEvent::SeriesChanged {
                series_id,
                library_id,
            } => {
                assert_eq!(series_id, "s1");
                assert_eq!(library_id, "l1");
            }
            other => panic!("unexpected: {other:?}"),
        }
    }

    #[test]
    fn parse_book_changed_event() {
        let event = KomgaEvent::parse(
            "BookChanged",
            r#"{"bookId":"b1","seriesId":"s1","libraryId":"l1"}"#,
        );
        match event {
            KomgaEvent::BookChanged {
                book_id,
                series_id,
                library_id,
            } => {
                assert_eq!(book_id, "b1");
                assert_eq!(series_id, "s1");
                assert_eq!(library_id, "l1");
            }
            other => panic!("unexpected: {other:?}"),
        }
    }

    fn session_test_client(api_key: &str) -> KomgaClient {
        KomgaClient::new(
            "http://localhost:25600",
            "admin@example.org",
            "admin",
            api_key,
            1024,
            AlternateTitleLabelsConfig::default(),
            vec!["en".to_string(), "ja".to_string(), "ja-ro".to_string()],
        )
        .expect("test client")
    }

    fn headers(pairs: &[(&str, &str)]) -> reqwest::header::HeaderMap {
        let mut map = reqwest::header::HeaderMap::new();
        for (k, v) in pairs {
            map.insert(
                reqwest::header::HeaderName::from_bytes(k.as_bytes()).unwrap(),
                v.parse().unwrap(),
            );
        }
        map
    }

    #[test]
    fn session_stores_x_auth_token_and_set_cookie() {
        let mut session = KomgaSession::default();
        session.store_from_headers(&headers(&[
            ("x-auth-token", "session-id-1"),
            ("set-cookie", "KOMGA-SESSION=abc123; Path=/; HttpOnly"),
        ]));
        assert_eq!(session.auth_token.as_deref(), Some("session-id-1"));
        assert_eq!(
            session.cookies.get("KOMGA-SESSION").map(String::as_str),
            Some("abc123")
        );

        // 服务端轮换即跟随：新 token 覆盖旧值。
        session.store_from_headers(&headers(&[("x-auth-token", "session-id-2")]));
        assert_eq!(session.auth_token.as_deref(), Some("session-id-2"));
        // cookie 不受影响（本次响应没带 Set-Cookie）。
        assert_eq!(
            session.cookies.get("KOMGA-SESSION").map(String::as_str),
            Some("abc123")
        );
    }

    #[test]
    fn session_blank_token_and_deleted_cookie_clear() {
        let mut session = KomgaSession::default();
        session.store_from_headers(&headers(&[
            ("x-auth-token", "session-id-1"),
            ("set-cookie", "KOMGA-SESSION=abc123; Path=/; HttpOnly"),
        ]));
        // 空 X-Auth-Token = 服务端使会话失效；Max-Age=0 = cookie 删除。
        session.store_from_headers(&headers(&[
            ("x-auth-token", ""),
            ("set-cookie", "KOMGA-SESSION=; Max-Age=0; Path=/"),
        ]));
        assert!(session.auth_token.is_none());
        assert!(session.is_empty());
    }

    #[tokio::test]
    async fn auth_prefers_session_over_credentials() {
        let client = session_test_client("");
        // 无会话：Basic + 空 X-Auth-Token（请服务端返回会话）。
        let req = client
            .attach_auth(
                client.http.get("http://localhost:25600/api/v1/libraries"),
                false,
            )
            .await;
        let req = req.build().unwrap();
        let auth = req
            .headers()
            .get(reqwest::header::AUTHORIZATION)
            .unwrap()
            .to_str()
            .unwrap();
        assert!(auth.starts_with("Basic "), "unexpected auth: {auth}");
        assert!(req.headers().contains_key(X_AUTH_TOKEN));

        // 存下会话后：只带 X-Auth-Token，不再带 Authorization。
        client
            .store_session(&headers(&[("x-auth-token", "session-id-1")]))
            .await;
        let req = client
            .attach_auth(
                client.http.get("http://localhost:25600/api/v1/libraries"),
                false,
            )
            .await;
        let req = req.build().unwrap();
        assert_eq!(req.headers().get(X_AUTH_TOKEN).unwrap(), "session-id-1");
        assert!(!req.headers().contains_key(reqwest::header::AUTHORIZATION));
        assert!(!req.headers().contains_key("x-api-key"));
    }

    #[tokio::test]
    async fn auth_cookie_fallback_without_credentials() {
        let client = session_test_client("");
        client
            .store_session(&headers(&[(
                "set-cookie",
                "KOMGA-SESSION=abc123; Path=/; HttpOnly",
            )]))
            .await;
        let req = client
            .attach_auth(
                client.http.get("http://localhost:25600/api/v1/libraries"),
                false,
            )
            .await;
        let req = req.build().unwrap();
        assert_eq!(
            req.headers().get(reqwest::header::COOKIE).unwrap(),
            "KOMGA-SESSION=abc123"
        );
        assert!(!req.headers().contains_key(reqwest::header::AUTHORIZATION));
    }

    #[tokio::test]
    async fn auth_api_key_mode_uses_session_after_login() {
        let client = session_test_client("test-api-key");
        let req = client
            .attach_auth(
                client.http.get("http://localhost:25600/api/v1/libraries"),
                false,
            )
            .await;
        let req = req.build().unwrap();
        assert_eq!(req.headers().get("x-api-key").unwrap(), "test-api-key");

        client
            .store_session(&headers(&[("x-auth-token", "session-id-9")]))
            .await;
        let req = client
            .attach_auth(
                client.http.get("http://localhost:25600/api/v1/libraries"),
                false,
            )
            .await;
        let req = req.build().unwrap();
        assert_eq!(req.headers().get(X_AUTH_TOKEN).unwrap(), "session-id-9");
        assert!(!req.headers().contains_key("x-api-key"));
    }
}
