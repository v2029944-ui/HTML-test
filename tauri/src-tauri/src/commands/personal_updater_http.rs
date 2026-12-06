//! HTTP reader for the four-byte signed updater fixture only.
//! Use one IPv4 loopback socket. Never resolve or follow Location.
use std::{
    io::{Read, Write},
    net::{Ipv4Addr, SocketAddr, TcpStream},
    time::{Duration, Instant},
};

const MAX_RESPONSE: usize = 4096;

pub(super) fn download(port: u16, timeout: Duration) -> Result<Vec<u8>, String> {
    let deadline = Instant::now() + timeout;
    let endpoint = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let mut stream = TcpStream::connect_timeout(&endpoint, timeout).map_err(|error| error.to_string())?;
    stream.set_write_timeout(Some(remaining(deadline)?)).map_err(|error| error.to_string())?;
    write!(stream, "GET /f32-updater-fixture HTTP/1.0\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n")
        .map_err(|error| error.to_string())?;

    let mut response = Vec::new();
    let mut chunk = [0; 512];
    loop {
        stream.set_read_timeout(Some(remaining(deadline)?)).map_err(|error| error.to_string())?;
        let count = stream.read(&mut chunk).map_err(|error| error.to_string())?;
        if count == 0 {
            break;
        }
        if response.len() + count > MAX_RESPONSE {
            return Err("Ответ диагностического updater слишком велик.".into());
        }
        response.extend_from_slice(&chunk[..count]);
        // Reject redirects at the status line, without reading a location or
        // waiting for a potentially unbounded response body.
        if let Some(end) = response.windows(2).position(|pair| pair == b"\r\n") {
            let status = response[..end].split(|&byte| byte == b' ').nth(1);
            match status {
                Some(b"200") => {}
                Some(code) if code.len() == 3 && code[0] == b'3' =>
                    return Err("Перенаправление диагностического updater запрещено.".into()),
                _ => return Err("Недопустимый HTTP-ответ диагностического updater.".into()),
            }
        }
    }
    let end = response.windows(4).position(|part| part == b"\r\n\r\n")
        .ok_or("Неполный HTTP-ответ диагностического updater.")?;
    let body = response.split_off(end + 4);
    if body.len() != 4 {
        return Err("Недопустимый размер тестового пакета updater.".into());
    }
    Ok(body)
}

fn remaining(deadline: Instant) -> Result<Duration, String> {
    deadline.checked_duration_since(Instant::now()).filter(|duration| !duration.is_zero())
        .ok_or_else(|| "Истекло время чтения диагностического updater.".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{io::BufRead, net::TcpListener, thread};

    fn exchange(response: &[u8]) -> Result<Vec<u8>, String> {
        let server = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = server.local_addr().unwrap().port();
        let response = response.to_vec();
        let worker = thread::spawn(move || {
            let (mut socket, _) = server.accept().unwrap();
            socket.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
            let mut reader = std::io::BufReader::new(&mut socket);
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            assert_eq!(line, "GET /f32-updater-fixture HTTP/1.0\r\n");
            loop {
                line.clear();
                assert_ne!(reader.read_line(&mut line).unwrap(), 0);
                if line == "\r\n" { break; }
            }
            socket.write_all(&response).unwrap();
        });
        let result = download(port, Duration::from_secs(3));
        worker.join().unwrap();
        result
    }

    #[test]
    fn reads_only_the_fixed_fixture_body() {
        assert_eq!(exchange(b"HTTP/1.0 200 OK\r\nContent-Length: 4\r\n\r\ntest").unwrap(), b"test");
        assert!(exchange(b"HTTP/1.0 200 OK\r\nContent-Length: 5\r\n\r\nextra").is_err());
        assert!(exchange(b"HTTP/1.0 200 OK\r\n\r\n").is_err());
    }

    #[test]
    fn rejects_302_without_contacting_the_destination() {
        let destination = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        destination.set_nonblocking(true).unwrap();
        let response = format!("HTTP/1.0 302 Found\r\nLocation: http://127.0.0.1:{}/target\r\nContent-Length: 0\r\n\r\n",
            destination.local_addr().unwrap().port());
        assert!(exchange(response.as_bytes())
            .unwrap_err().contains("Перенаправление"));
        assert_eq!(destination.accept().unwrap_err().kind(), std::io::ErrorKind::WouldBlock);
    }
}
