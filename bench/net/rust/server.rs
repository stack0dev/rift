// Loopback benchmark only. Each thread serves one persistent connection.
use std::io::{self, Read, Write};
use std::net::{TcpListener, TcpStream};

fn serve(mut socket: TcpStream) -> io::Result<()> {
    socket.set_nodelay(true)?;
    let mut sequence = 0u64;
    let mut buf = Vec::new();
    let mut chunk = [0; 4096];
    loop {
        let n = socket.read(&mut chunk)?;
        if n == 0 {
            return Ok(());
        }
        buf.extend_from_slice(&chunk[..n]);
        let mut at = 0;
        while let Some(i) = buf[at..].windows(4).position(|w| w == b"\r\n\r\n") {
            at += i + 4;
            sequence += 1;
            let body = format!(r#"{{"id":{sequence},"ok":true}}"#);
            let head = "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: ";
            let response = format!("{head}{}\r\n\r\n{body}", body.len());
            socket.write_all(response.as_bytes())?;
        }
        buf.drain(..at);
    }
}

fn main() -> io::Result<()> {
    let listener = TcpListener::bind(std::env::args().nth(1).unwrap())?;
    println!("{}", listener.local_addr()?);
    for connection in listener.incoming() {
        let socket = connection?;
        std::thread::spawn(move || serve(socket));
    }
    Ok(())
}
