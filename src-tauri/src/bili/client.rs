use std::time::{Duration, Instant};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;

use super::types::PageInfo;
use super::BiliError;

const UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";
const REFERER: &str = "https://www.bilibili.com/";
const MIN_INTERVAL: Duration = Duration::from_millis(200);

/// B 站开放接口客户端：全部请求串行并强制 ≥200ms 间隔，规避 412 风控。
///
/// @author mkc
/// @date 2026-12-27 10:55:35
#[allow(dead_code)] // 由 Task 7 探源/列表命令接入调用
pub struct BiliClient {
    http: reqwest::Client,
    gate: Mutex<Instant>,
}

/// view 接口 data 中本模块需要的字段：标题、封面与全部分 P。
///
/// @author mkc
/// @date 2026-12-27 10:55:35
#[allow(dead_code)] // 由 Task 7 消费
#[derive(Debug, Clone, Deserialize)]
pub struct ViewData {
    pub title: String,
    pub pic: String,
    pub pages: Vec<PageInfo>,
}

/// B 站统一响应外层：镜像 code/message/data 三字段结构。
/// data 用 Option 承接——错误响应（如 -412）里 data 常为 null 或缺失。
///
/// @author mkc
/// @date 2026-12-27 10:58:50
#[derive(Deserialize)]
struct Envelope<T> {
    code: i64,
    message: String,
    data: Option<T>,
}

/// nav 接口 data 中本模块需要的字段（B 站返回 camelCase 键）。
///
/// @author mkc
/// @date 2026-12-27 15:07:36
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct NavData {
    is_login: bool,
    uname: String,
}

/// nav 登录态查询结果，序列化给前端即 `{isLogin, uname}`。
///
/// @author mkc
/// @date 2026-12-27 15:07:36
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NavInfo {
    pub is_login: bool,
    /// 登录用户名；未登录或接口返回空串时为 None
    pub uname: Option<String>,
}

/// 从 Netscape cookies.txt 文本拼出 `name=value; ` 形式的 Cookie 请求头，只取 bilibili 域行。
/// 行格式为 7 列制表符分隔（域名、域匹配、路径、安全、过期、名、值），第 1 列域名、第 6/7 列名值；
/// 注释行与字段不足的行直接跳过。
///
/// @param text cookies.txt 全文
/// @return 拼接后的 Cookie 头；没有可用的 bilibili 域条目时返回 None
/// @author mkc
/// @date 2026-12-27 15:07:36
/// @update mkc
/// @updateDate 2026-12-27 15:16:02
pub fn parse_netscape_cookie_header(text: &str) -> Option<String> {
    let mut parts: Vec<String> = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let fields: Vec<&str> = line.split('\t').collect();
        if fields.len() < 7 {
            continue;
        }
        if !fields[0].contains("bilibili") {
            continue;
        }
        parts.push(format!("{}={}", fields[5], fields[6]));
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join("; "))
    }
}

/// 校验 B 站统一响应外层并把 data 反序列化成目标类型。
/// 错误响应里 data 常缺失或为 null，故外层字段先行、data 后置解包。
///
/// @param body 已解析成 Value 的完整响应 JSON
/// @return data 字段对应的 T；code != 0 时不返回
/// @throws BiliError::Api code 非 0（含 -412 风控）；BiliError::Parse data 结构不符或为空
/// @author mkc
/// @date 2026-12-27 10:55:35
pub fn unwrap_envelope<T: DeserializeOwned>(body: serde_json::Value) -> Result<T, BiliError> {
    let env: Envelope<T> =
        serde_json::from_value(body).map_err(|e| BiliError::Parse(e.to_string()))?;
    if env.code != 0 {
        return Err(BiliError::Api { code: env.code, msg: env.message });
    }
    env.data.ok_or_else(|| BiliError::Parse("响应缺少 data".into()))
}

impl BiliClient {
    /// 构造客户端（共享连接池，禁止每请求新建）。
    ///
    /// @return 配置好 UA/Referer/连接池的客户端实例
    /// @throws BiliError::Network reqwest 构建失败（系统 TLS 不可用等）
    /// @author mkc
    /// @date 2026-12-27 10:55:35
    #[allow(dead_code)] // 由 Task 7 消费
    pub fn new() -> Result<Self, BiliError> {
        let http = reqwest::Client::builder()
            .user_agent(UA)
            .default_headers({
                let mut h = reqwest::header::HeaderMap::new();
                h.insert(reqwest::header::REFERER, REFERER.parse().unwrap());
                h
            })
            .build()?;
        Ok(Self { http, gate: Mutex::new(Instant::now() - MIN_INTERVAL) })
    }

    /// 取视频元信息与全部分P（view 一次给全，M1 不单独调 pagelist 也行，
    /// 但保留 list_pages 契约走轻量 pagelist 接口）。
    ///
    /// @param bvid 视频 BV 号（原样传入接口查询参数）
    /// @return 标题、封面与分 P 列表
    /// @throws BiliError::Network 请求失败；BiliError::HttpStatus 非 200；BiliError::Api/Parse 见 unwrap_envelope
    /// @author mkc
    /// @date 2026-12-27 10:55:35
    #[allow(dead_code)] // 由 Task 7 消费
    pub async fn view(&self, bvid: &str) -> Result<ViewData, BiliError> {
        let body = self.get("https://api.bilibili.com/x/web-interface/view", &[("bvid", bvid)], None).await?;
        unwrap_envelope(body)
    }

    /// 轻量接口取全部分 P，不含标题封面。
    ///
    /// @param bvid 视频 BV 号
    /// @return 分 P 列表
    /// @throws BiliError::Network 请求失败；BiliError::HttpStatus 非 200；BiliError::Api/Parse 见 unwrap_envelope
    /// @author mkc
    /// @date 2026-12-27 10:55:35
    #[allow(dead_code)] // 由 Task 7 消费
    pub async fn pagelist(&self, bvid: &str) -> Result<Vec<PageInfo>, BiliError> {
        let body = self.get("https://api.bilibili.com/x/player/pagelist", &[("bvid", bvid)], None).await?;
        unwrap_envelope(body)
    }

    /// 查询登录态（nav 接口）。带 cookies 时按 Netscape 文件拼 Cookie 头，
    /// B 站据此返回 isLogin/uname；匿名请求 isLogin 为 false。
    ///
    /// @param cookie_path cookies.txt 路径；None 匿名查询
    /// @return 登录态信息；未登录时 uname 为 None
    /// @throws BiliError::Parse cookie 文件读取失败；BiliError::Network/HttpStatus/Api 同 get
    /// @author mkc
    /// @date 2026-12-27 15:07:36
    pub async fn nav(&self, cookie_path: Option<&std::path::Path>) -> Result<NavInfo, BiliError> {
        let cookie_header = match cookie_path {
            Some(p) => {
                let text = std::fs::read_to_string(p)
                    .map_err(|e| BiliError::Parse(format!("读取 cookies 文件失败：{e}")))?;
                parse_netscape_cookie_header(&text)
            }
            None => None,
        };
        let body = self
            .get("https://api.bilibili.com/x/web-interface/nav", &[], cookie_header.as_deref())
            .await?;
        let data: NavData = unwrap_envelope(body)?;
        Ok(NavInfo {
            is_login: data.is_login,
            uname: (!data.uname.is_empty()).then_some(data.uname),
        })
    }

    /// 发起 GET 并返回原始 JSON 响应体，不做外层校验（交给 unwrap_envelope）。
    /// 200ms 串行闸门：锁 gate 后距上次请求不足间隔先补齐等待，再放行真正请求。
    ///
    /// @param url 接口地址
    /// @param qs 查询参数键值对
    /// @param cookie 可选 Cookie 请求头（登录态检测用），None 不带
    /// @return 完整响应 JSON（含 code/message/data 外层）
    /// @throws BiliError::Network 请求失败；BiliError::HttpStatus 非 200
    /// @author mkc
    /// @date 2026-12-27 10:58:50
    /// @update mkc
    /// @updateDate 2026-12-27 15:07:36
    async fn get(
        &self,
        url: &str,
        qs: &[(&str, &str)],
        cookie: Option<&str>,
    ) -> Result<serde_json::Value, BiliError> {
        {
            // 串行闸门：距上次请求不足间隔就先补齐等待
            let mut last = self.gate.lock().await;
            let elapsed = last.elapsed();
            if elapsed < MIN_INTERVAL {
                tokio::time::sleep(MIN_INTERVAL - elapsed).await;
            }
            *last = Instant::now();
        }
        let mut req = self.http.get(url).query(qs);
        if let Some(c) = cookie {
            req = req.header(reqwest::header::COOKIE, c);
        }
        let resp = req.send().await?;
        let status = resp.status();
        if status != reqwest::StatusCode::OK {
            return Err(BiliError::HttpStatus(status.as_u16()));
        }
        Ok(resp.json().await?)
    }
}

#[cfg(test)]
mod tests {
    use crate::bili::client::unwrap_envelope;

    #[test]
    fn unwraps_view_envelope() {
        let body = serde_json::json!({
            "code": 0, "message": "0",
            "data": {
                "title": "测试视频", "pic": "https://i0.hdslb.com/x.jpg",
                "pages": [
                    {"page": 1, "part": "曲目A", "duration": 210.5},
                    {"page": 190, "part": "曲目B", "duration": 180.0}
                ]
            }
        });
        let v: super::ViewData = unwrap_envelope(body).unwrap();
        assert_eq!(v.title, "测试视频");
        assert_eq!(v.pages.len(), 2);
        assert_eq!(v.pages[1].page, 190);
    }

    #[test]
    fn surfaces_api_error_code() {
        let body = serde_json::json!({"code": -412, "message": "request blocked"});
        let e = unwrap_envelope::<serde_json::Value>(body).unwrap_err();
        assert!(matches!(e, super::super::BiliError::Api { code: -412, .. }));
    }

    #[test]
    fn unwraps_nav_envelope() {
        let body = serde_json::json!({
            "code": 0, "message": "0",
            "data": {"isLogin": true, "uname": "测试用户", "mid": 123}
        });
        let n: super::NavData = unwrap_envelope(body).unwrap();
        assert!(n.is_login);
        assert_eq!(n.uname, "测试用户");
    }

    #[test]
    fn nav_logged_out_has_empty_uname() {
        let body = serde_json::json!({
            "code": 0, "message": "0",
            "data": {"isLogin": false, "uname": "", "mid": 0}
        });
        let n: super::NavData = unwrap_envelope(body).unwrap();
        assert!(!n.is_login);
        assert!(n.uname.is_empty());
    }

    #[test]
    fn cookie_header_skips_comments_and_foreign_domains() {
        // #HttpOnly_ 前缀行同样以 # 开头被跳过；字段不足的行也跳过
        let text = "# Netscape HTTP Cookie File\n\
            #HttpOnly_.bilibili.com\tTRUE\t/\tFALSE\t1900000000\thttp_only\tshould_not_appear\n\
            .bilibili.com\tTRUE\t/\tFALSE\t1900000000\tSESSDATA\tabc123\n\
            .example.com\tTRUE\t/\tFALSE\t1900000000\tevil\tshould_not_appear\n\
            .bilibili.com\tTRUE\t/\tFALSE\t1900000000\tbili_jit\tdef456\n\
            short\tline\n";
        let h = super::parse_netscape_cookie_header(text).unwrap();
        assert_eq!(h, "SESSDATA=abc123; bili_jit=def456");
    }

    #[test]
    fn cookie_header_none_when_no_bilibili_rows() {
        assert!(super::parse_netscape_cookie_header("# only comments\n").is_none());
        assert!(super::parse_netscape_cookie_header("").is_none());
        assert!(super::parse_netscape_cookie_header(
            ".example.com\tTRUE\t/\tFALSE\t1\tk\tv\n").is_none());
    }
}
