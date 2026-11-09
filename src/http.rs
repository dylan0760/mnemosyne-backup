//! Minimal HTTPS GET using WinHTTP (built into Windows). Uses the system proxy
//! configuration and certificate store, and follows redirects.

use crate::util::to_wide;
use anyhow::{anyhow, bail, Result};
use std::ffi::c_void;
use std::io::Write;
use windows_sys::Win32::Networking::WinHttp::*;

struct Handle(*mut c_void);

impl Drop for Handle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                WinHttpCloseHandle(self.0);
            }
        }
    }
}

fn last_error(what: &str) -> anyhow::Error {
    let e = std::io::Error::last_os_error();
    let code = e.raw_os_error().unwrap_or(0);
    let hint = match code {
        12007 => " (the server name could not be resolved - are you online?)",
        12029 | 12030 => " (could not connect - check your internet connection or proxy)",
        12002 => " (the connection timed out)",
        12175 | 12045 | 12169 => " (the server's security certificate could not be verified)",
        _ => "",
    };
    anyhow!("{} failed: error {}{}", what, code, hint)
}

/// Split `https://host/path?query` into (host, path).
pub fn split_url(url: &str) -> Result<(String, String)> {
    let rest = url.strip_prefix("https://").ok_or_else(|| anyhow!("only https:// URLs are supported"))?;
    let (host, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    if host.is_empty() || host.contains('@') || host.contains(':') {
        bail!("unsupported URL: {}", url);
    }
    Ok((host.to_string(), path.to_string()))
}

/// GET `url`, streaming the body into `sink`. `progress(done, total)` is called after each
/// chunk and may return an error to abort. Returns the HTTP status code.
pub fn get(
    url: &str,
    headers: &[(&str, &str)],
    sink: &mut dyn Write,
    progress: &mut dyn FnMut(u64, Option<u64>) -> Result<()>,
) -> Result<u32> {
    let (host, path) = split_url(url)?;
    let agent = to_wide(&format!("{}/{}", "MnemosyneBackup", crate::util::APP_VERSION));
    unsafe {
        let session = Handle(WinHttpOpen(agent.as_ptr(), WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, std::ptr::null(), std::ptr::null(), 0));
        if session.0.is_null() {
            return Err(last_error("Starting the network connection"));
        }
        let whost = to_wide(&host);
        let connect = Handle(WinHttpConnect(session.0, whost.as_ptr(), INTERNET_DEFAULT_HTTPS_PORT, 0));
        if connect.0.is_null() {
            return Err(last_error("Connecting"));
        }
        let verb = to_wide("GET");
        let wpath = to_wide(&path);
        let request = Handle(WinHttpOpenRequest(
            connect.0,
            verb.as_ptr(),
            wpath.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
            WINHTTP_FLAG_SECURE,
        ));
        if request.0.is_null() {
            return Err(last_error("Opening the request"));
        }
        for (k, v) in headers {
            let h = to_wide(&format!("{}: {}", k, v));
            WinHttpAddRequestHeaders(request.0, h.as_ptr(), u32::MAX, WINHTTP_ADDREQ_FLAG_ADD);
        }
        if WinHttpSendRequest(request.0, std::ptr::null(), 0, std::ptr::null(), 0, 0, 0) == 0 {
            return Err(last_error("Sending the request"));
        }
        if WinHttpReceiveResponse(request.0, std::ptr::null_mut()) == 0 {
            return Err(last_error("Receiving the response"));
        }
        let mut status = 0u32;
        let mut len = 4u32;
        WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            std::ptr::null(),
            &mut status as *mut u32 as *mut c_void,
            &mut len,
            std::ptr::null_mut(),
        );
        let mut total_buf = [0u8; 64];
        let mut tlen = total_buf.len() as u32;
        let total = if WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_CONTENT_LENGTH,
            std::ptr::null(),
            total_buf.as_mut_ptr() as *mut c_void,
            &mut tlen,
            std::ptr::null_mut(),
        ) != 0
        {
            let s: Vec<u16> = total_buf[..tlen as usize].chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
            String::from_utf16_lossy(&s).trim().parse::<u64>().ok()
        } else {
            None
        };

        let mut buf = vec![0u8; 64 * 1024];
        let mut done = 0u64;
        loop {
            let mut read = 0u32;
            if WinHttpReadData(request.0, buf.as_mut_ptr() as *mut c_void, buf.len() as u32, &mut read) == 0 {
                return Err(last_error("Downloading"));
            }
            if read == 0 {
                break;
            }
            sink.write_all(&buf[..read as usize])?;
            done += read as u64;
            progress(done, total)?;
        }
        Ok(status)
    }
}

/// GET into memory, refusing bodies larger than `limit` bytes.
pub fn get_bytes(url: &str, headers: &[(&str, &str)], limit: u64) -> Result<(u32, Vec<u8>)> {
    let mut body = Vec::new();
    let status = get(url, headers, &mut body, &mut |done, _| {
        if done > limit {
            bail!("response too large");
        }
        Ok(())
    })?;
    Ok((status, body))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls() {
        assert_eq!(
            split_url("https://api.github.com/repos/a/b/releases/latest").unwrap(),
            ("api.github.com".into(), "/repos/a/b/releases/latest".into())
        );
        assert_eq!(split_url("https://example.com").unwrap().1, "/");
        assert!(split_url("http://example.com/x").is_err());
        assert!(split_url("https://user@evil.com/x").is_err());
    }
}
