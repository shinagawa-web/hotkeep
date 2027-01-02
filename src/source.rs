use std::io;
use std::net::SocketAddr;
use std::sync::Mutex;

use tokio::net::{TcpSocket, TcpStream, ToSocketAddrs, lookup_host};

use crate::measures::hold;

pub const SETTING: &str = "bind-source-addr";

static SOURCE: Mutex<String> = Mutex::new(String::new());

pub fn show() -> String {
    hold(&SOURCE).clone()
}

pub fn change(source: &[u8]) {
    *hold(&SOURCE) = String::from_utf8_lossy(source).into();
}

async fn find() -> Vec<SocketAddr> {
    let source = show();
    if source.is_empty() {
        return Vec::new();
    }
    let found = lookup_host((&*source, 0)).await;
    found.into_iter().flatten().collect()
}

pub async fn connect(place: impl ToSocketAddrs) -> io::Result<TcpStream> {
    let sources = find().await;
    if sources.is_empty() {
        return TcpStream::connect(place).await;
    }
    let places: Vec<_> = lookup_host(place).await?.collect();
    for place in &places {
        let is_same_kind = |source: &&SocketAddr| source.is_ipv4() == place.is_ipv4();
        if let Some(source) = sources.iter().find(is_same_kind) {
            let kinds = [TcpSocket::new_v6, TcpSocket::new_v4];
            let socket = kinds[usize::from(place.is_ipv4())]()?;
            if socket.bind(*source).is_ok() {
                return socket.connect(*place).await;
            }
        }
    }
    TcpStream::connect(&*places).await
}
