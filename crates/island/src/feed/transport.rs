use super::MIB;
use anyhow::{Result, ensure};
use std::{net::IpAddr, time::Duration};
use ureq::{
    Agent, Body,
    config::Config,
    http::{Response, StatusCode, Uri},
    tls::{RootCerts, TlsConfig, TlsProvider},
    unversioned::{
        resolver::{DefaultResolver, ResolvedSocketAddrs, Resolver},
        transport::{DefaultConnector, NextTimeout},
    },
};
use url::{Host, Url};

pub(super) fn address(input: &str) -> Result<Url> {
    let url = Url::parse(input)?;
    ensure!(
        input.split_once("://").is_some_and(|(scheme, rest)| {
            scheme.eq_ignore_ascii_case(url.scheme())
                && !rest.starts_with('/')
                && !rest.split('/').next().unwrap_or_default().contains('@')
        }) && !input.contains('\\')
            && !input.chars().any(char::is_control)
            && url.query().is_none()
            && url.fragment().is_none(),
        "请使用无凭据、查询参数和片段的绝对地址"
    );
    let loopback = match url.host() {
        Some(Host::Domain("localhost")) => true,
        Some(Host::Ipv4(ip)) => ip.is_loopback(),
        Some(Host::Ipv6(ip)) => ip.to_canonical().is_loopback(),
        _ => false,
    };
    ensure!(
        url.scheme() == "https" || (url.scheme() == "http" && loopback),
        "仅支持 HTTPS，回环开发地址可用 HTTP"
    );
    Ok(url)
}

#[derive(Debug)]
pub(super) enum Network {
    Feed,
    Public,
}

impl Network {
    pub(super) fn agent(self) -> Agent {
        // 不继承环境代理和凭据，不跟随跳转。总时限从 DNS 覆盖到读完响应体。
        let config = Agent::config_builder()
            .proxy(None)
            .max_redirects(0)
            .http_status_as_error(false)
            .timeout_resolve(Some(Duration::from_secs(5)))
            .timeout_connect(Some(Duration::from_secs(10)))
            .timeout_global(Some(Duration::from_secs(60)))
            .tls_config(
                TlsConfig::builder()
                    .provider(TlsProvider::NativeTls)
                    .root_certs(RootCerts::PlatformVerifier)
                    .build(),
            )
            .build();
        Agent::with_parts(config, DefaultConnector::default(), self)
    }
}

impl Resolver for Network {
    fn resolve(
        &self,
        uri: &Uri,
        config: &Config,
        timeout: NextTimeout,
    ) -> Result<ResolvedSocketAddrs, ureq::Error> {
        // 检查传给连接器的同一批地址，避免预检后再次解析被 DNS 重绑定绕过。
        let addresses = DefaultResolver::default().resolve(uri, config, timeout)?;
        if addresses.iter().all(|addr| match self {
            Self::Feed => {
                uri.scheme_str() == Some("https") || addr.ip().to_canonical().is_loopback()
            }
            Self::Public => public_ip(addr.ip()),
        }) {
            Ok(addresses)
        } else {
            Err(ureq::Error::Other("目标 IP 不符合地址限制".into()))
        }
    }
}

fn public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            // 私网、回环、链路本地、共享地址、文档/基准测试、组播和保留地址。
            !v4.is_private()
                && !v4.is_loopback()
                && !v4.is_link_local()
                && !v4.is_documentation()
                && !matches!(
                    v4.octets(),
                    [0 | 224..=255, ..]
                        | [100, 64..=127, ..]
                        | [192, 0, 0, _]
                        | [192, 88, 99, _]
                        | [198, 18..=19, ..]
                )
        }
        IpAddr::V6(v6) => {
            // 仅接受全球单播，另排除协议专用、文档与 6to4；映射 IPv4 和 NAT64 也不可用。
            matches!(v6.segments()[0], 0x2000..=0x3fff)
                && !matches!(
                    v6.segments(),
                    [0x2001, 0..=0x1ff | 0xdb8, ..] | [0x2002, ..] | [0x3fff, 0..=0xfff, ..]
                )
        }
    }
}

pub(super) fn bytes(response: Response<Body>, limit: u64) -> Result<Vec<u8>> {
    let status = response.status();
    ensure!(status == StatusCode::OK, "请求失败：HTTP {status}");
    let body = response.into_body();
    ensure!(
        body.content_length().is_none_or(|size| size <= limit),
        "响应超过 {limit} 字节"
    );
    // 分块传输或没有 Content-Length 时仍以读到的字节数为准。
    Ok(body.into_with_config().limit(limit).read_to_vec()?)
}

/// 截图和宿主更新只走匿名公开 HTTPS 直链，与插件源隔离连接池。
pub fn public_file(url: &str, limit: u64) -> Result<Vec<u8>> {
    let url = address(url)?;
    ensure!(url.scheme() == "https", "必须使用 HTTPS 直链");
    let mut request = Network::Public.agent().get(url.as_str());
    // 超过截图上限的安装包给慢速连接最多 10 分钟；DNS、建连及日常后台检查仍用短时限。
    if limit > 8 * MIB {
        request = request
            .config()
            .timeout_global(Some(Duration::from_secs(600)))
            .build();
    }
    bytes(request.call()?, limit)
}

pub fn screenshot(url: &str) -> Result<Vec<u8>> {
    public_file(url, 8 * MIB)
}

#[test]
fn screenshot_ip_policy_covers_special_ranges_and_embedded_ipv4() {
    for ip in [
        "0.0.0.0",
        "10.1.2.3",
        "100.64.0.1",
        "127.0.0.2",
        "169.254.169.254",
        "172.31.1.1",
        "192.168.0.1",
        "198.18.0.1",
        "224.0.0.1",
        "255.255.255.255",
        "::",
        "::1",
        "::ffff:10.1.2.3",
        "64:ff9b::a01:203",
        "2001:db8::1",
        "2002:7f00:1::",
        "fc00::1",
        "fe80::1",
        "ff02::1",
    ] {
        assert!(!public_ip(ip.parse().unwrap()), "{ip}");
    }
    for ip in ["1.1.1.1", "2606:4700:4700::1111"] {
        assert!(public_ip(ip.parse().unwrap()), "{ip}");
    }
}
