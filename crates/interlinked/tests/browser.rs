#![cfg(target_os = "macos")]

use std::io::{Read, Write};
use std::net::TcpListener;
use std::process::Command;

#[test]
#[ignore = "Opens an isolated WebKit window in a logged-in Mac session"]
fn browser_controls_use_an_actual_webview() {
    let temp = tempfile::tempdir().unwrap();
    let test = temp.path().join("test-browser");
    let build = Command::new("clang")
        .args([
            "-I.",
            "-fobjc-arc",
            "-fblocks",
            "-mmacosx-version-min=13.0",
            "-framework",
            "Foundation",
            "-framework",
            "AppKit",
            "-framework",
            "WebKit",
            "-framework",
            "ImageIO",
            "tests/browser.m",
            "-o",
        ])
        .arg(&test)
        .status()
        .unwrap();
    assert!(build.success());
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/", server.local_addr().unwrap());
    let fixture = std::thread::spawn(move || {
        let (mut client, _) = server.accept().unwrap();
        let _ = client.read(&mut [0u8; 4096]).unwrap();
        let html = r#"<input id="field"><button onclick="this.textContent=document.getElementById('field').value">Go</button>"#;
        write!(client,"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",html.len(),html).unwrap();
    });
    let status = Command::new(test)
        .arg("src/browser.js")
        .arg(url)
        .status()
        .unwrap();
    assert!(status.success());
    fixture.join().unwrap();
}
