//! Local DIAL discovery and app lifecycle. Discovery only performs reads.
//! Samsung also advertises AirPlay when SSDP is filtered; that is a discovery
//! hint, never permission to send media through AirPlay or to launch an app.

use std::collections::HashSet;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::time::Duration;

use mdns_sd::{ServiceDaemon, ServiceEvent};
use quick_xml::events::Event;
use reqwest::{Client, Method};
use url::Url;

use super::{Device, Error, Protocol, local_address};

const ORIGIN: &str = "https://www.youtube.com";
const LIMIT: usize = 64 * 1024;

pub(super) fn valid_endpoint(endpoint: &Url, host: IpAddr) -> bool {
    local_address(host)
        && endpoint.scheme() == "http"
        && endpoint
            .host_str()
            .and_then(|host| host.trim_matches(['[', ']']).parse::<IpAddr>().ok())
            == Some(host)
        && endpoint.username().is_empty()
        && endpoint.password().is_none()
        && endpoint.query().is_none()
        && endpoint.fragment().is_none()
        && endpoint.path().ends_with("/YouTube")
}

static HTTP: std::sync::LazyLock<Option<Client>> = std::sync::LazyLock::new(|| {
    reqwest::ClientBuilder::new()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(2))
        .timeout(Duration::from_secs(4))
        .build()
        .ok()
});

fn client() -> Result<Client, Error> {
    HTTP.clone().ok_or(Error::Unavailable)
}

async fn body(mut response: reqwest::Response) -> Result<Vec<u8>, Error> {
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| Error::Failed)? {
        if bytes.len() + chunk.len() > LIMIT {
            return Err(Error::InvalidResponse);
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

struct AppInfo {
    state: String,
    screen: String,
    stop: Option<String>,
}

fn app_info(bytes: &[u8]) -> Result<AppInfo, Error> {
    let mut reader = quick_xml::Reader::from_reader(bytes);
    reader.config_mut().trim_text(true);
    let mut tag = Vec::new();
    let mut name = String::new();
    let mut info = AppInfo {
        state: String::new(),
        screen: String::new(),
        stop: None,
    };
    loop {
        match reader.read_event().map_err(|_| Error::InvalidResponse)? {
            Event::Start(element) | Event::Empty(element) => {
                tag = element.local_name().as_ref().to_vec();
                if tag == b"link" {
                    let mut relation = None;
                    let mut href = None;
                    for attribute in element.attributes() {
                        let attribute = attribute.map_err(|_| Error::InvalidResponse)?;
                        let value = attribute
                            .normalized_value(quick_xml::XmlVersion::Implicit1_0)
                            .map_err(|_| Error::InvalidResponse)?
                            .into_owned();
                        match attribute.key.as_ref() {
                            b"rel" => relation = Some(value),
                            b"href" => href = Some(value),
                            _ => {}
                        }
                    }
                    if relation.as_deref() == Some("run") {
                        info.stop = href;
                    }
                }
            }
            Event::Text(text) => {
                let decoded = text.decode().map_err(|_| Error::InvalidResponse)?;
                let text =
                    quick_xml::escape::unescape(&decoded).map_err(|_| Error::InvalidResponse)?;
                match tag.as_slice() {
                    b"name" => name = text.into_owned(),
                    b"state" => info.state = text.into_owned(),
                    b"screenId" => info.screen = text.into_owned(),
                    _ => {}
                }
            }
            Event::End(_) => tag.clear(),
            Event::Eof => break,
            _ => {}
        }
    }
    if name != "YouTube"
        || !matches!(info.state.as_str(), "running" | "stopped" | "hidden")
        || info.screen.len() > 1024
    {
        return Err(Error::NoYouTube);
    }
    Ok(info)
}

async fn info(client: &Client, endpoint: &Url, host: IpAddr) -> Result<AppInfo, Error> {
    if !valid_endpoint(endpoint, host) {
        return Err(Error::InvalidRequest);
    }
    status(client, endpoint).await
}

/// The app's status at an endpoint [`valid_endpoint`] already accepted.
async fn status(client: &Client, endpoint: &Url) -> Result<AppInfo, Error> {
    let response = client
        .get(endpoint.clone())
        .header("Origin", ORIGIN)
        .send()
        .await
        .map_err(|_| Error::NoYouTube)?;
    if !response.status().is_success() {
        return Err(Error::NoYouTube);
    }
    app_info(&body(response).await?)
}

pub(super) async fn find(host: IpAddr) -> Result<Device, Error> {
    if !local_address(host) {
        return Err(Error::InvalidRequest);
    }
    let client = client()?;
    // Asking the TV itself returns its real DIAL address (LG, Roku and others
    // use their own ports), and a reply from the address asked passes
    // stateful firewalls that drop replies to a multicast search.
    let socket = bind(None).await?;
    for location in search(&socket, SocketAddr::new(host, 1900), Duration::from_secs(2))
        .await
        .into_iter()
        .filter(|(source, _)| *source == host)
        .map(|(_, location)| location)
    {
        if let Ok(endpoint) = described(&client, host, location).await {
            return Ok(device(host, endpoint));
        }
    }
    for (port, path) in [
        (8080, "/ws/apps/YouTube"),
        (8008, "/apps/YouTube"),
        (8060, "/dial/YouTube"),
    ] {
        let endpoint = endpoint(host, port, path)?;
        if info(&client, &endpoint, host).await.is_ok() {
            return Ok(device(host, endpoint));
        }
    }
    Err(Error::NoYouTube)
}

fn device(host: IpAddr, endpoint: Url) -> Device {
    Device {
        host,
        name: "YouTube on TV".into(),
        protocol: Protocol::YouTube { endpoint },
    }
}

/// Follows a device description to its DIAL application URL.
async fn described(client: &Client, host: IpAddr, location: Url) -> Result<Url, Error> {
    let response = client
        .get(location)
        .send()
        .await
        .map_err(|_| Error::Failed)?;
    let base = response
        .headers()
        .get("Application-URL")
        .and_then(|h| h.to_str().ok())
        .ok_or(Error::NoYouTube)?;
    let endpoint = Url::parse(&format!("{}/YouTube", base.trim_end_matches('/')))
        .map_err(|_| Error::InvalidResponse)?;
    info(client, &endpoint, host).await?;
    Ok(endpoint)
}

fn endpoint(host: IpAddr, port: u16, path: &str) -> Result<Url, Error> {
    let mut url = Url::parse("http://localhost").map_err(|_| Error::InvalidRequest)?;
    url.set_ip_host(host).map_err(|_| Error::InvalidRequest)?;
    url.set_port(Some(port))
        .map_err(|_| Error::InvalidRequest)?;
    url.set_path(path);
    Ok(url)
}

/// The screen of a YouTube app the TV already shows, so a send joins it
/// instead of closing what is on screen.
pub(super) async fn running_screen(endpoint: &Url, host: IpAddr) -> Result<Option<String>, Error> {
    let app = info(&client()?, endpoint, host).await?;
    Ok((app.state == "running" && !app.screen.is_empty()).then_some(app.screen))
}

pub(super) async fn launch(endpoint: &Url, host: IpAddr) -> Result<String, Error> {
    let client = client()?;
    if !valid_endpoint(endpoint, host) {
        return Err(Error::InvalidRequest);
    }
    launch_at(&client, endpoint).await
}

/// [`launch`] at an endpoint [`valid_endpoint`] already accepted.
async fn launch_at(client: &Client, endpoint: &Url) -> Result<String, Error> {
    let app = status(client, endpoint).await?;
    // A previous remote can leave a queued video behind the TV's login screen.
    // Start a fresh receiver before creating our Lounge session. DIAL makes the
    // stop link optional: without one, the launch below reaches the running app.
    if app.state != "stopped" && app.stop.is_some() {
        stop_at(client, endpoint).await?;
        let mut stopped = false;
        for _ in 0..10 {
            if status(client, endpoint).await?.state == "stopped" {
                stopped = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        if !stopped {
            return Err(Error::Unconfirmed);
        }
    }
    let response = client
        .post(endpoint.clone())
        .header("Origin", ORIGIN)
        .header("Content-Type", "text/plain; charset=utf-8")
        // Samsung rejects an empty launch without an explicit length (411).
        .header("Content-Length", "0")
        .body("")
        .send()
        .await
        .map_err(|_| Error::Failed)?;
    #[cfg(test)]
    eprintln!("DIAL launch status: {}", response.status().as_u16());
    if !response.status().is_success() {
        return Err(Error::Failed);
    }
    // Starting a TV app can take considerably longer than a Cast receiver.
    for _ in 0..30 {
        if let Ok(app) = status(client, endpoint).await
            && !app.screen.is_empty()
        {
            return Ok(app.screen);
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    Err(Error::Unconfirmed)
}

pub(super) async fn stop(endpoint: &Url, host: IpAddr) -> Result<(), Error> {
    let client = client()?;
    if !valid_endpoint(endpoint, host) {
        return Err(Error::InvalidRequest);
    }
    stop_at(&client, endpoint).await
}

/// [`stop`] at an endpoint [`valid_endpoint`] already accepted.
async fn stop_at(client: &Client, endpoint: &Url) -> Result<(), Error> {
    let app = status(client, endpoint).await?;
    if app.state == "stopped" {
        return Ok(());
    }
    let base = Url::parse(&format!("{}/", endpoint.as_str())).map_err(|_| Error::InvalidRequest)?;
    let target = base
        .join(app.stop.as_deref().ok_or(Error::Unsupported)?)
        .map_err(|_| Error::InvalidRequest)?;
    if target.origin() != endpoint.origin()
        || !target.path().starts_with(base.path())
        || target.query().is_some()
        || target.fragment().is_some()
        || !target.username().is_empty()
        || target.password().is_some()
    {
        return Err(Error::InvalidResponse);
    }
    let response = client
        .request(Method::DELETE, target)
        .header("Origin", ORIGIN)
        .header("Content-Length", "0")
        .send()
        .await
        .map_err(|_| Error::Failed)?;
    if !response.status().is_success() {
        return Err(Error::Failed);
    }
    Ok(())
}

struct Mdns(ServiceDaemon);
impl Drop for Mdns {
    fn drop(&mut self) {
        let _ = self.0.shutdown();
    }
}

pub(super) async fn discover() -> Result<Vec<Device>, Error> {
    let (hints, descriptions) = tokio::join!(mdns_hosts(), ssdp_descriptions());
    let client = client()?;
    let mut found = Vec::new();
    let mut tasks = tokio::task::JoinSet::new();
    for (host, name) in hints.unwrap_or_default().into_iter().take(32) {
        tasks.spawn(async move {
            find(host).await.map(|mut device| {
                device.name = name;
                device
            })
        });
    }
    for (host, location) in descriptions.into_iter().take(32) {
        let client = client.clone();
        tasks.spawn(async move { Ok(device(host, described(&client, host, location).await?)) });
    }
    while let Some(result) = tasks.join_next().await {
        if let Ok(Ok(device)) = result
            && !found.iter().any(|known: &Device| known.host == device.host)
        {
            found.push(device);
        }
    }
    Ok(found)
}

/// Addresses announced over mDNS, probed for a YouTube DIAL endpoint. Samsung
/// and LG announce AirPlay; Android TV and Google TV announce Google Cast.
async fn mdns_hosts() -> Result<Vec<(IpAddr, String)>, Error> {
    let daemon = Mdns(ServiceDaemon::new().map_err(|_| Error::Unavailable)?);
    let airplay = daemon
        .0
        .browse("_airplay._tcp.local.")
        .map_err(|_| Error::Unavailable)?;
    let cast = daemon
        .0
        .browse("_googlecast._tcp.local.")
        .map_err(|_| Error::Unavailable)?;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    let mut hosts = Vec::new();
    loop {
        let event = tokio::select! {
            event = tokio::time::timeout_at(deadline, airplay.recv_async()) => event,
            event = tokio::time::timeout_at(deadline, cast.recv_async()) => event,
        };
        let Ok(Ok(event)) = event else { break };
        if let ServiceEvent::ServiceResolved(info) = event {
            let name = info
                .get_property_val_str("fn")
                .or_else(|| info.get_property_val_str("model"))
                .unwrap_or("YouTube on TV");
            let name: String = name.chars().filter(|c| !c.is_control()).take(80).collect();
            for host in info.get_addresses_v4() {
                let host = IpAddr::V4(host);
                if local_address(host)
                    && !hosts.iter().any(|(ip, _)| *ip == host)
                    && hosts.len() < 32
                {
                    hosts.push((host, name.clone()));
                }
            }
        }
    }
    Ok(hosts)
}

const SSDP: SocketAddr = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(239, 255, 255, 250)), 1900);

/// One socket per local IPv4 interface: with a VPN or container bridge the
/// default route may not be the TV's network.
async fn ssdp_descriptions() -> Vec<(IpAddr, Url)> {
    let mut addresses: Vec<Ipv4Addr> = if_addrs::get_if_addrs()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|interface| match interface.ip() {
            IpAddr::V4(ip) if !interface.is_loopback() && local_address(IpAddr::V4(ip)) => Some(ip),
            _ => None,
        })
        .collect();
    // Home networks first: container bridges (172.16/12) can outnumber them.
    addresses.sort_by_key(|ip| {
        (
            !ip.octets().starts_with(&[192, 168]),
            ip.octets()[0] != 10,
            *ip,
        )
    });
    addresses.dedup();
    addresses.truncate(16);
    let mut sockets = Vec::new();
    for address in addresses {
        if let Ok(socket) = bind(Some(address)).await {
            sockets.push(socket);
        }
    }
    if sockets.is_empty()
        && let Ok(socket) = bind(None).await
    {
        sockets.push(socket);
    }
    let mut searches = tokio::task::JoinSet::new();
    for socket in sockets {
        searches.spawn(async move { search(&socket, SSDP, Duration::from_secs(4)).await });
    }
    let mut seen = HashSet::new();
    let mut found = Vec::new();
    while let Some(result) = searches.join_next().await {
        for (host, location) in result.unwrap_or_default() {
            if found.len() < 32 && seen.insert(location.clone()) {
                found.push((host, location));
            }
        }
    }
    found
}

async fn bind(interface: Option<Ipv4Addr>) -> Result<tokio::net::UdpSocket, Error> {
    let socket = socket2::Socket::new(
        socket2::Domain::IPV4,
        socket2::Type::DGRAM,
        Some(socket2::Protocol::UDP),
    )
    .map_err(|_| Error::Unavailable)?;
    let address = interface.unwrap_or(Ipv4Addr::UNSPECIFIED);
    if let Some(interface) = interface {
        socket
            .set_multicast_if_v4(&interface)
            .map_err(|_| Error::Unavailable)?;
    }
    socket
        .set_multicast_ttl_v4(2)
        .map_err(|_| Error::Unavailable)?;
    socket
        .set_nonblocking(true)
        .map_err(|_| Error::Unavailable)?;
    socket
        .bind(&SocketAddr::new(IpAddr::V4(address), 0).into())
        .map_err(|_| Error::Unavailable)?;
    tokio::net::UdpSocket::from_std(socket.into()).map_err(|_| Error::Unavailable)
}

/// Sends the search three times, since one lost datagram would hide a TV.
async fn search(
    socket: &tokio::net::UdpSocket,
    target: SocketAddr,
    wait: Duration,
) -> Vec<(IpAddr, Url)> {
    let message = format!(
        "M-SEARCH * HTTP/1.1\r\nHOST: {target}\r\nMAN: \"ssdp:discover\"\r\nMX: 2\r\nST: urn:dial-multiscreen-org:service:dial:1\r\n\r\n"
    );
    let start = tokio::time::Instant::now();
    let deadline = start + wait;
    let resend = [
        Duration::ZERO,
        Duration::from_millis(400),
        Duration::from_millis(1000),
    ];
    let mut sent = 0;
    let mut buffer = [0; 16 * 1024];
    let mut found = Vec::new();
    loop {
        if sent < resend.len() && tokio::time::Instant::now() >= start + resend[sent] {
            let _ = socket.send_to(message.as_bytes(), target).await;
            sent += 1;
        }
        let until = resend
            .get(sent)
            .map_or(deadline, |delay| (start + *delay).min(deadline));
        match tokio::time::timeout_at(until, socket.recv_from(&mut buffer)).await {
            Ok(Ok((length, source))) => {
                if local_address(source.ip()) && found.len() < 32 {
                    for location in locations(&buffer[..length], source.ip()) {
                        if !found.iter().any(|(_, known)| *known == location) {
                            found.push((source.ip(), location));
                        }
                    }
                }
            }
            Ok(Err(_)) if sent >= resend.len() => break,
            Ok(Err(_)) => {}
            Err(_) if tokio::time::Instant::now() >= deadline => break,
            Err(_) => {}
        }
    }
    found
}

/// Description URLs of a search reply, only on the replying address.
fn locations(reply: &[u8], source: IpAddr) -> Vec<Url> {
    String::from_utf8_lossy(reply)
        .lines()
        .filter_map(|line| {
            let (key, value) = line.split_once(':')?;
            if !key.eq_ignore_ascii_case("location") {
                return None;
            }
            let location = Url::parse(value.trim()).ok()?;
            (location.scheme() == "http"
                && location.host_str().and_then(|h| h.parse::<IpAddr>().ok()) == Some(source)
                && location.username().is_empty()
                && location.password().is_none()
                && location.query().is_none()
                && location.fragment().is_none())
            .then_some(location)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_running_instance_link_can_stop_the_app() {
        let app = app_info(br#"<service><name>YouTube</name><state>running</state><link href="run" rel="run"/><link rel="help" href="help"/></service>"#).unwrap();
        assert_eq!(app.stop.as_deref(), Some("run"));
        let app = app_info(
            br#"<service><name>YouTube</name><state>running</state><link href="help"/></service>"#,
        )
        .unwrap();
        assert!(app.stop.is_none());
    }

    #[test]
    fn dial_status_accepts_namespaces_and_never_treats_an_uninstalled_app_as_a_target() {
        let app = app_info(br#"<service xmlns="urn:dial-multiscreen-org:schemas:dial"><name>YouTube</name><state>running</state><link rel="run" href="run"/><additionalData><screenId>synthetic-screen</screenId></additionalData></service>"#).unwrap();
        assert_eq!(app.state, "running");
        assert_eq!(app.screen, "synthetic-screen");
        assert_eq!(app.stop.as_deref(), Some("run"));
        assert!(app_info(b"<service><name>Other</name><state>running</state></service>").is_err());
        assert!(
            app_info(b"<service><name>YouTube</name><state>installable</state></service>").is_err()
        );
        let app =
            app_info(b"<service><name>YouTube</name><state>stopped</state></service>").unwrap();
        assert!(app.screen.is_empty());
    }

    #[test]
    fn endpoints_stay_on_the_selected_private_ip_without_credentials_or_redirects() {
        let host = "192.168.1.20".parse().unwrap();
        assert!(valid_endpoint(
            &Url::parse("http://192.168.1.20:8080/ws/apps/YouTube").unwrap(),
            host
        ));
        for url in [
            "http://example.com/apps/YouTube",
            "http://192.168.1.21/apps/YouTube",
            "http://synthetic@192.168.1.20/apps/YouTube",
            "http://192.168.1.20/apps/YouTube?token=synthetic",
            "file:///apps/YouTube",
        ] {
            assert!(!valid_endpoint(&Url::parse(url).unwrap(), host));
        }
        assert!(!valid_endpoint(
            &Url::parse("http://127.0.0.1/apps/YouTube").unwrap(),
            "127.0.0.1".parse().unwrap()
        ));
    }

    #[test]
    fn search_replies_only_yield_plain_descriptions_on_the_replying_address() {
        let source: IpAddr = "192.168.1.20".parse().unwrap();
        let reply = b"HTTP/1.1 200 OK\r\nCACHE-CONTROL: max-age=1800\r\nlocation: http://192.168.1.20:36866/description.xml\r\nST: urn:dial-multiscreen-org:service:dial:1\r\n\r\n";
        assert_eq!(
            locations(reply, source),
            [Url::parse("http://192.168.1.20:36866/description.xml").unwrap()]
        );
        for location in [
            "http://192.168.1.21:8060/dial/dd.xml",
            "https://192.168.1.20/description.xml",
            "http://synthetic@192.168.1.20/description.xml",
            "http://192.168.1.20/description.xml?token=synthetic",
        ] {
            let reply = format!("HTTP/1.1 200 OK\r\nLOCATION: {location}\r\n\r\n");
            assert!(locations(reply.as_bytes(), source).is_empty(), "{location}");
        }
    }

    #[test]
    fn an_app_without_a_stop_link_is_still_a_target() {
        // DIAL makes the stop link optional; launch then skips the stop.
        let app = app_info(
            b"<service><name>YouTube</name><state>running</state><additionalData><screenId>synthetic</screenId></additionalData></service>",
        )
        .unwrap();
        assert!(app.stop.is_none());
        assert_eq!(app.screen, "synthetic");
    }

    use crate::fake_http::{Server, reply};

    fn app_xml(state: &str, screen: &str, stop: Option<&str>) -> String {
        let link = stop
            .map(|href| format!(r#"<link rel="run" href="{href}"/>"#))
            .unwrap_or_default();
        format!(
            "<service><name>YouTube</name><state>{state}</state>{link}<additionalData><screenId>{screen}</screenId></additionalData></service>"
        )
    }

    fn app_endpoint(server: &Server) -> Url {
        Url::parse(&format!("{}/apps/YouTube", server.url)).unwrap()
    }

    /// `(method, path)` of each request the TV received.
    fn calls(server: &Server) -> Vec<(String, String)> {
        server
            .requests()
            .into_iter()
            .map(|request| (request.method, request.path))
            .collect()
    }

    fn call(method: &str, path: &str) -> (String, String) {
        (method.to_owned(), path.to_owned())
    }

    #[tokio::test]
    async fn launch_stops_a_running_app_and_returns_the_screen_of_the_fresh_one() {
        let server = Server::start(vec![
            reply(200, app_xml("running", "old-screen", Some("run"))),
            // `stop` reads the status again before following its link.
            reply(200, app_xml("running", "old-screen", Some("run"))),
            reply(200, ""),
            reply(200, app_xml("stopped", "", None)),
            reply(201, ""),
            reply(200, app_xml("running", "synthetic-screen", Some("run"))),
        ])
        .await;
        let screen = launch_at(&client().unwrap(), &app_endpoint(&server)).await;
        assert_eq!(screen, Ok("synthetic-screen".to_owned()));
        assert_eq!(
            calls(&server),
            [
                call("GET", "/apps/YouTube"),
                call("GET", "/apps/YouTube"),
                call("DELETE", "/apps/YouTube/run"),
                call("GET", "/apps/YouTube"),
                call("POST", "/apps/YouTube"),
                call("GET", "/apps/YouTube"),
            ]
        );
        let requests = server.requests();
        assert!(
            requests
                .iter()
                .all(|request| request.header("Origin") == Some(ORIGIN))
        );
        for request in requests.iter().filter(|request| request.method != "GET") {
            assert_eq!(request.header("Content-Length"), Some("0"));
        }
    }

    #[tokio::test]
    async fn launch_starts_a_stopped_app_without_stopping_it_first() {
        let server = Server::start(vec![
            reply(200, app_xml("stopped", "", Some("run"))),
            reply(201, ""),
            reply(200, app_xml("running", "synthetic-screen", Some("run"))),
        ])
        .await;
        let screen = launch_at(&client().unwrap(), &app_endpoint(&server)).await;
        assert_eq!(screen, Ok("synthetic-screen".to_owned()));
        assert_eq!(
            calls(&server),
            [
                call("GET", "/apps/YouTube"),
                call("POST", "/apps/YouTube"),
                call("GET", "/apps/YouTube"),
            ]
        );
    }

    #[tokio::test]
    async fn launch_reaches_a_running_app_without_a_stop_link_directly() {
        let server = Server::start(vec![
            reply(200, app_xml("running", "", None)),
            reply(200, ""),
            reply(200, app_xml("running", "synthetic-screen", None)),
        ])
        .await;
        let screen = launch_at(&client().unwrap(), &app_endpoint(&server)).await;
        assert_eq!(screen, Ok("synthetic-screen".to_owned()));
        assert_eq!(
            calls(&server),
            [
                call("GET", "/apps/YouTube"),
                call("POST", "/apps/YouTube"),
                call("GET", "/apps/YouTube"),
            ]
        );
    }

    #[tokio::test]
    async fn a_refused_launch_fails_without_waiting_for_a_screen() {
        let server = Server::start(vec![
            reply(200, app_xml("stopped", "", None)),
            reply(404, ""),
        ])
        .await;
        let screen = launch_at(&client().unwrap(), &app_endpoint(&server)).await;
        assert_eq!(screen, Err(Error::Failed));
        assert_eq!(server.requests().len(), 2);
    }

    #[tokio::test]
    async fn stop_deletes_only_a_link_inside_the_app() {
        for href in [
            "http://127.0.0.2:9/apps/YouTube/run",
            "../Netflix/run",
            "run?instance=synthetic",
            "run#synthetic",
            "http://synthetic@{origin}/apps/YouTube/run",
        ] {
            let server = Server::start(vec![]).await;
            let origin = server.url.trim_start_matches("http://");
            let href = href.replace("{origin}", origin);
            server.push(reply(200, app_xml("running", "s", Some(&href))));
            let stopped = stop_at(&client().unwrap(), &app_endpoint(&server)).await;
            assert_eq!(stopped, Err(Error::InvalidResponse), "{href}");
            assert_eq!(calls(&server), [call("GET", "/apps/YouTube")], "{href}");
        }
    }

    #[tokio::test]
    async fn stop_sends_nothing_to_a_stopped_app_and_needs_a_link_for_a_running_one() {
        let server = Server::start(vec![reply(200, app_xml("stopped", "", Some("run")))]).await;
        assert_eq!(
            stop_at(&client().unwrap(), &app_endpoint(&server)).await,
            Ok(())
        );
        assert_eq!(server.requests().len(), 1);

        let server = Server::start(vec![reply(200, app_xml("running", "s", None))]).await;
        assert_eq!(
            stop_at(&client().unwrap(), &app_endpoint(&server)).await,
            Err(Error::Unsupported)
        );
        assert_eq!(server.requests().len(), 1);

        let server = Server::start(vec![
            reply(200, app_xml("running", "s", Some("run"))),
            reply(403, ""),
        ])
        .await;
        assert_eq!(
            stop_at(&client().unwrap(), &app_endpoint(&server)).await,
            Err(Error::Failed)
        );
    }

    #[tokio::test]
    async fn a_refused_or_oversized_status_is_not_a_youtube_app() {
        let server = Server::start(vec![reply(404, "")]).await;
        assert_eq!(
            status(&client().unwrap(), &app_endpoint(&server))
                .await
                .err(),
            Some(Error::NoYouTube)
        );
        let server = Server::start(vec![reply(200, vec![b' '; LIMIT + 1])]).await;
        assert_eq!(
            status(&client().unwrap(), &app_endpoint(&server))
                .await
                .err(),
            Some(Error::InvalidResponse)
        );
    }

    #[tokio::test]
    async fn commands_for_a_tv_outside_the_private_network_send_nothing() {
        let server = Server::start(vec![]).await;
        let endpoint = app_endpoint(&server);
        let loopback: IpAddr = "127.0.0.1".parse().unwrap();
        let other: IpAddr = "192.168.1.20".parse().unwrap();
        for host in [loopback, other] {
            assert_eq!(launch(&endpoint, host).await, Err(Error::InvalidRequest));
            assert_eq!(stop(&endpoint, host).await, Err(Error::InvalidRequest));
            assert_eq!(
                running_screen(&endpoint, host).await,
                Err(Error::InvalidRequest)
            );
        }
        for host in ["127.0.0.1", "8.8.8.8"] {
            assert_eq!(
                find(host.parse().unwrap()).await.err(),
                Some(Error::InvalidRequest)
            );
        }
        assert!(server.requests().is_empty());
    }

    #[tokio::test]
    async fn a_description_leads_only_to_an_app_on_the_described_tv() {
        let server = Server::start(vec![]).await;
        let base = server.url.clone();
        drop(server);
        // The description points at another address than the TV that sent it.
        let mut description = reply(200, "");
        description.extra = format!("Application-URL: {base}/apps/\r\n");
        let server = Server::start(vec![description, reply(200, "")]).await;
        let location = Url::parse(&format!("{}/description.xml", server.url)).unwrap();
        let tv: IpAddr = "192.168.1.20".parse().unwrap();
        assert_eq!(
            described(&client().unwrap(), tv, location.clone()).await,
            Err(Error::InvalidRequest)
        );
        assert_eq!(calls(&server), [call("GET", "/description.xml")]);
        // A description without an application URL names no app.
        assert_eq!(
            described(&client().unwrap(), tv, location).await,
            Err(Error::NoYouTube)
        );
    }

    #[tokio::test]
    async fn a_search_is_sent_three_times_and_ignores_replies_from_outside_the_private_network() {
        let tv = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let target = tv.local_addr().unwrap();
        let socket = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let answer = async {
            let mut queries = Vec::new();
            let mut buffer = [0; 2048];
            for _ in 0..3 {
                let (length, from) = tv.recv_from(&mut buffer).await.unwrap();
                queries.push(String::from_utf8_lossy(&buffer[..length]).into_owned());
                let reply = format!(
                    "HTTP/1.1 200 OK\r\nLOCATION: http://{}/description.xml\r\n\r\n",
                    target.ip()
                );
                tv.send_to(reply.as_bytes(), from).await.unwrap();
            }
            queries
        };
        let (found, queries) =
            tokio::join!(search(&socket, target, Duration::from_millis(1500)), answer);
        assert!(found.is_empty());
        assert_eq!(queries.len(), 3);
        for query in &queries {
            assert!(query.starts_with("M-SEARCH * HTTP/1.1\r\n"), "{query}");
            assert!(query.contains(&format!("HOST: {target}\r\n")), "{query}");
            assert!(
                query.contains("ST: urn:dial-multiscreen-org:service:dial:1\r\n"),
                "{query}"
            );
        }
    }

    #[tokio::test]
    #[ignore = "manual authorized TV playback; set YOUTFAST_TEST_TV_IP"]
    async fn live_youtube_dial_playback_and_controls() {
        let host: IpAddr = std::env::var("YOUTFAST_TEST_TV_IP")
            .unwrap()
            .parse()
            .unwrap();
        let found = discover().await.unwrap();
        eprintln!(
            "DIAL discovery includes requested TV: {}",
            found.iter().any(|device| device.host == host)
        );
        let device = find(host).await.unwrap();
        let Protocol::YouTube { endpoint } = device.protocol else {
            unreachable!()
        };
        let screen = launch(&endpoint, host).await.unwrap();
        let mut lounge = crate::lounge::Session::connect(
            &screen,
            &youtfast_youtube::backoff::RequestGate::default(),
        )
        .await
        .unwrap();
        lounge.play("jNQXAC9IVRw", 0).await.unwrap();
        eprintln!("Requested video confirmed playing");
        lounge.control(super::super::Control::Pause).await.unwrap();
        eprintln!("Pause sent");
        lounge
            .control(super::super::Control::Forward)
            .await
            .unwrap();
        lounge.control(super::super::Control::Rewind).await.unwrap();
        eprintln!("Relative seeks sent");
        lounge
            .control(super::super::Control::VolumeDown)
            .await
            .unwrap();
        lounge
            .control(super::super::Control::VolumeUp)
            .await
            .unwrap();
        eprintln!("Volume controls sent and restored");
        lounge.control(super::super::Control::Play).await.unwrap();
        stop(&endpoint, host).await.unwrap();
        eprintln!("DIAL stop completed");
    }
}
