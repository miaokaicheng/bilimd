use std::time::{Duration, Instant};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;

use super::danmaku::DanmakuElem;
use super::types::PageInfo;
use super::BiliError;

const UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";
const REFERER: &str = "https://www.bilibili.com/";
const MIN_INTERVAL: Duration = Duration::from_millis(200);
/// 单页弹幕分段数上限：每段 6 分钟，60 段覆盖 6 小时超长视频，超出即停并保留已取数据。
const MAX_DM_SEGMENTS: u32 = 60;
/// 弹幕分段接口单段覆盖的视频时长（秒）。
const SEG_SPAN_SECS: f64 = 360.0;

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
/// 行格式为 7 列制表符分隔（域名、域匹配、路径、安全、过期、名、值），第 1 列域名、第 6/7 列名值。
/// 导出工具把 HttpOnly 的 Cookie（SESSDATA/bili_jct 在 B 站均为 HttpOnly）写成 `#HttpOnly_` 前缀行，
/// 该前缀需先剥掉再按普通行解析；其余注释行与字段不足的行跳过。
///
/// @param text cookies.txt 全文
/// @return 拼接后的 Cookie 头；没有可用的 bilibili 域条目时返回 None
/// @author mkc
/// @date 2026-12-27 15:07:36
/// @update mkc
/// @updateDate 2026-12-27 15:16:02
/// @update mkc
/// @updateDate 2026-12-27 13:31:21
pub fn parse_netscape_cookie_header(text: &str) -> Option<String> {
    let mut parts: Vec<String> = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let line = line.strip_prefix("#HttpOnly_").unwrap_or(line);
        if line.starts_with('#') {
            continue;
        }
        let fields: Vec<&str> = line.split('\t').collect();
        if fields.len() < 7 {
            continue;
        }
        // 域按后缀匹配且要求点边界：`.bilibili.com`/`www.bilibili.com` 命中，`fakebilibili.com` 不命中
        let domain = fields[0].trim_start_matches('.');
        if domain != "bilibili.com" && !domain.ends_with(".bilibili.com") {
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

    /// 抓取单页全部弹幕（分段 protobuf 接口，每段覆盖 6 分钟）：自 segment_index=1
    /// 逐段请求扫描全部在程分段。中段空段（冷门视频弹幕分布不均）只跳过不终止；
    /// 真实错误（非 304 的异常状态码 / protobuf 解码失败）直接报错。
    /// XML 组装由调用方用 danmaku::build_xml 完成。
    ///
    /// @param cid 分 P 的 cid（接口 oid 参数）
    /// @param duration_secs 分P时长（秒）：决定扫描段数；≤0 走兜底口径——
    ///        扫到连续两段空即停，上限 60 段
    /// @return 全部在程分段的弹幕列表（分段顺序）；无弹幕时为空列表
    /// @throws BiliError::Network 请求失败；BiliError::HttpStatus 非 200 且非 304；BiliError::Parse 分段体不是合法 protobuf
    /// @author mkc
    /// @date 2026-12-27 18:58:00
    pub async fn danmaku_elems(&self, cid: u64, duration_secs: f64) -> Result<Vec<DanmakuElem>, BiliError> {
        let oid = cid.to_string();
        scan_segments(duration_secs, move |index| {
            let seg = index.to_string();
            let oid = oid.clone();
            async move {
                match self
                    .get_bytes(
                        "https://api.bilibili.com/x/v2/dm/web/seg.so",
                        &[("type", "1"), ("oid", oid.as_str()), ("segment_index", seg.as_str())],
                        None,
                    )
                    .await
                {
                    // 304 空体表示该段无弹幕，与 200 空体统一为空段，由扫描循环决定跳过还是收尾
                    Ok(b) => Ok(b),
                    Err(BiliError::HttpStatus(304)) => Ok(Vec::new()),
                    Err(e) => Err(e),
                }
            }
        })
        .await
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
    /// @update mkc
    /// @updateDate 2026-12-27 17:46:33
    async fn get(
        &self,
        url: &str,
        qs: &[(&str, &str)],
        cookie: Option<&str>,
    ) -> Result<serde_json::Value, BiliError> {
        let bytes = self.get_bytes(url, qs, cookie).await?;
        serde_json::from_slice(&bytes).map_err(|e| BiliError::Parse(e.to_string()))
    }

    /// 发起 GET 返回响应体原始字节，承载 200ms 串行闸门与状态码校验。
    /// JSON 接口与弹幕二进制/压缩接口共用此出口。
    ///
    /// @param url 接口地址
    /// @param qs 查询参数键值对
    /// @param cookie 可选 Cookie 请求头，None 不带
    /// @return 响应体字节
    /// @throws BiliError::Network 请求或读体失败；BiliError::HttpStatus 非 200
    /// @author mkc
    /// @date 2026-12-27 17:46:33
    async fn get_bytes(
        &self,
        url: &str,
        qs: &[(&str, &str)],
        cookie: Option<&str>,
    ) -> Result<Vec<u8>, BiliError> {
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
        Ok(resp.bytes().await?.to_vec())
    }
}

/// 弹幕扫描段数：按分P时长 ceil(duration/360)，至少 1、至多 60；
/// 时长 ≤0 或非有限值（旧库行缺时长）返回上限 60，由扫描循环走「连续两段空即停」兜底。
///
/// @param duration_secs 分P时长（秒）
/// @return 应扫描的分段数上限
/// @author mkc
/// @date 2026-12-27 18:58:00
pub(crate) fn segment_count(duration_secs: f64) -> u32 {
    if !duration_secs.is_finite() || duration_secs <= 0.0 {
        return MAX_DM_SEGMENTS;
    }
    let n = (duration_secs / SEG_SPAN_SECS).ceil();
    if n < 1.0 {
        return 1;
    }
    if n > MAX_DM_SEGMENTS as f64 {
        return MAX_DM_SEGMENTS;
    }
    n as u32
}

/// 分段扫描循环（独立成纯协程便于注入假段数据测试）。fetch 返回该段响应体字节，
/// 304/空段一律归一为空 vec。已知时长按 segment_count 扫满在程分段，中段空段只跳过
/// 不终止（弹幕时间分布不均，早停会丢后段）；时长未知的兜底口径为连续两段空即停、
/// 上限 60 段。解码失败与真实请求错误立即返回 Err。
///
/// @param duration_secs 分P时长（秒），≤0 走兜底口径
/// @param fetch 分段取数回调：入参段号（1 起），出参该段响应体（空 vec 表示无弹幕）
/// @return 全部在程分段的弹幕列表（分段顺序）
/// @throws BiliError fetch 回调透传的真实错误；BiliError::Parse 分段体不是合法 protobuf
/// @author mkc
/// @date 2026-12-27 18:58:00
async fn scan_segments<F, Fut>(duration_secs: f64, mut fetch: F) -> Result<Vec<DanmakuElem>, BiliError>
where
    F: FnMut(u32) -> Fut,
    Fut: std::future::Future<Output = Result<Vec<u8>, BiliError>>,
{
    let fallback = !duration_secs.is_finite() || duration_secs <= 0.0;
    let total = segment_count(duration_secs);
    let mut elems = Vec::new();
    let mut empty_streak = 0u32;
    for index in 1..=total {
        let bytes = fetch(index).await?;
        if bytes.is_empty() {
            empty_streak += 1;
            if fallback && empty_streak >= 2 {
                break;
            }
            continue;
        }
        empty_streak = 0;
        elems.extend(super::danmaku::decode_segment(&bytes).map_err(BiliError::Parse)?);
    }
    Ok(elems)
}

#[cfg(test)]
mod tests {
    use crate::bili::client::{scan_segments, segment_count, unwrap_envelope, MAX_DM_SEGMENTS};
    use crate::bili::danmaku::encode_test_segment;
    use crate::bili::BiliError;

    #[tokio::test]
    async fn scan_skips_middle_empty_segment_and_keeps_later_ones() {
        // 冷门视频中段时间无弹幕（304/空体）不得终止扫描：段 2 空、段 3 有弹幕仍要收齐
        let s1 = encode_test_segment(1, 1000, "段1");
        let s3 = encode_test_segment(3, 601000, "段3");
        let e = scan_segments(1080.0, move |i| {
            let s1 = s1.clone();
            let s3 = s3.clone();
            async move {
                match i {
                    1 => Ok(s1),
                    2 => Ok(Vec::new()),
                    3 => Ok(s3),
                    _ => Ok(Vec::new()),
                }
            }
        })
        .await
        .unwrap();
        assert_eq!(e.iter().map(|x| x.id).collect::<Vec<_>>(), vec![1, 3]);
    }

    #[tokio::test]
    async fn scan_fallback_stops_after_two_consecutive_empties() {
        // 时长未知（≤0）兜底：段 1 有、段 2 空、段 3 空 → 连续两段空即停，不再请求段 4+
        let s1 = encode_test_segment(1, 1000, "段1");
        let hits = std::rc::Rc::new(std::cell::Cell::new(0u32));
        let counted = hits.clone();
        let e = scan_segments(0.0, move |i| {
            counted.set(counted.get() + 1);
            let s1 = s1.clone();
            async move {
                match i {
                    1 => Ok(s1),
                    _ => Ok(Vec::new()),
                }
            }
        })
        .await
        .unwrap();
        assert_eq!(e.len(), 1);
        assert_eq!(hits.get(), 3, "应在段 3（第二段连续空）后停止");
    }

    #[tokio::test]
    async fn scan_returns_err_on_real_failure() {
        // 非 304 的真实错误直接终止报错，已收数据不返回
        let err = scan_segments(400.0, |i| async move {
            if i == 1 {
                Ok(encode_test_segment(1, 1000, "段1"))
            } else {
                Err(BiliError::HttpStatus(500))
            }
        })
        .await
        .unwrap_err();
        assert!(matches!(err, BiliError::HttpStatus(500)));
    }

    #[test]
    fn segment_count_from_duration() {
        assert_eq!(segment_count(0.0), MAX_DM_SEGMENTS); // 无时长 → 兜底上限
        assert_eq!(segment_count(-3.0), MAX_DM_SEGMENTS);
        assert_eq!(segment_count(f64::NAN), MAX_DM_SEGMENTS);
        assert_eq!(segment_count(1.0), 1); // 不足一段也扫一段
        assert_eq!(segment_count(360.0), 1);
        assert_eq!(segment_count(361.0), 2);
        assert_eq!(segment_count(210.5 * 3.0), 2); // 631.5s → 2 段
        assert_eq!(segment_count(60.0 * 360.0), 60);
        assert_eq!(segment_count(360000.0), MAX_DM_SEGMENTS); // 超上限截断
    }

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
    fn cookie_header_includes_httponly_and_skips_foreign_domains() {
        // SESSDATA 是 HttpOnly，导出为 #HttpOnly_ 前缀行，剥前缀后必须解析进来；
        // 非 bilibili 后缀域与伪域（fakebilibili.com）、字段不足行跳过
        let text = "# Netscape HTTP Cookie File\n\
            #HttpOnly_.bilibili.com\tTRUE\t/\tFALSE\t1900000000\tSESSDATA\tabc123\n\
            .bilibili.com\tTRUE\t/\tFALSE\t1900000000\tbili_jct\tdfg456\n\
            .example.com\tTRUE\t/\tFALSE\t1900000000\tevil\tshould_not_appear\n\
            fakebilibili.com\tTRUE\t/\tFALSE\t1900000000\tspoof\tshould_not_appear\n\
            short\tline\n";
        let h = super::parse_netscape_cookie_header(text).unwrap();
        assert_eq!(h, "SESSDATA=abc123; bili_jct=dfg456");
    }

    #[test]
    fn cookie_header_mixed_plain_and_httponly_file() {
        // 导出文件常见普通行与 HttpOnly 行混排；子域与裸域形式均命中
        let text = "# Netscape HTTP Cookie File\n\
            www.bilibili.com\tFALSE\t/\tFALSE\t0\tDedeUserID\t123\n\
            #HttpOnly_.bilibili.com\tTRUE\t/\tFALSE\t0\tbili_jct\tccc\n\
            bilibili.com\tTRUE\t/\tFALSE\t0\tbuvid3\tbbb\n\
            # comment line\n";
        let h = super::parse_netscape_cookie_header(text).unwrap();
        assert_eq!(h, "DedeUserID=123; bili_jct=ccc; buvid3=bbb");
    }

    #[test]
    fn cookie_header_none_when_no_bilibili_rows() {
        assert!(super::parse_netscape_cookie_header("# only comments\n").is_none());
        assert!(super::parse_netscape_cookie_header("").is_none());
        assert!(super::parse_netscape_cookie_header(
            ".example.com\tTRUE\t/\tFALSE\t1\tk\tv\n").is_none());
    }
}
