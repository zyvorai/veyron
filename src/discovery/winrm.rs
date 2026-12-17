// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! A small WinRM client: SOAP over HTTPS at `/wsman` with Basic authentication, running ONE
//! fixed PowerShell script per call. There is no way to pass script text from a request: the
//! script is a `&'static str` chosen by this crate.
//!
//! Not supported, on purpose: plain HTTP, NTLM, Kerberos/Negotiate, CredSSP, message encryption.
//! Those need dependencies Veyron does not ship; a host that only offers them gets a clear error.
//!
//! Tested against a recorded/fake WinRM transport, not verified against a real Hyper-V host.

use std::future::Future;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;

use super::transport::{DiscError, MAX_BODY};

/// Receive polls before giving up (each waits up to `OPERATION_TIMEOUT` on the host).
const MAX_POLLS: usize = 12;
const OPERATION_TIMEOUT: &str = "PT20S";
/// WSMan fault code the host sends when a Receive had nothing to say yet: poll again.
const FAULT_OPERATION_TIMEOUT: &str = "2150858793";

const NS_SHELL: &str = "http://schemas.microsoft.com/wbem/wsman/1/windows/shell";
const RESOURCE_CMD: &str = "http://schemas.microsoft.com/wbem/wsman/1/windows/shell/cmd";
const ACTION_CREATE: &str = "http://schemas.xmlsoap.org/ws/2004/09/transfer/Create";
const ACTION_DELETE: &str = "http://schemas.xmlsoap.org/ws/2004/09/transfer/Delete";
const ACTION_COMMAND: &str = "http://schemas.microsoft.com/wbem/wsman/1/windows/shell/Command";
const ACTION_RECEIVE: &str = "http://schemas.microsoft.com/wbem/wsman/1/windows/shell/Receive";
const ACTION_SIGNAL: &str = "http://schemas.microsoft.com/wbem/wsman/1/windows/shell/Signal";
const SIGNAL_TERMINATE: &str =
    "http://schemas.microsoft.com/wbem/wsman/1/windows/shell/signal/terminate";

pub struct SoapReply {
    pub status: u16,
    pub body: String,
}

/// Posts one SOAP envelope to the host's `/wsman` endpoint. The real one is HTTPS only.
pub trait Soap: Send + Sync {
    fn post(&self, envelope: String) -> impl Future<Output = Result<SoapReply, DiscError>> + Send;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PsOutput {
    pub stdout: String,
    pub stderr: String,
    pub exit_code: i32,
}

pub struct WinRm<S: Soap> {
    pub(crate) soap: S,
    endpoint: String,
}

impl<S: Soap> WinRm<S> {
    /// `origin` is `https://host[:port]`; the endpoint is `origin/wsman`.
    pub fn new(soap: S, origin: &str) -> Self {
        Self {
            soap,
            endpoint: format!("{}/wsman", origin.trim_end_matches('/')),
        }
    }

    /// Run a fixed PowerShell script and return its output. `script` is `'static` so request data
    /// can never end up in it.
    pub async fn run_ps(&self, script: &'static str) -> Result<PsOutput, DiscError> {
        let shell = self.create_shell().await?;
        let result = self.run_in_shell(&shell, script).await;
        // Best effort: a left-over shell only times out on the host.
        let _ = self.send(ACTION_DELETE, &shell, "", "").await;
        result
    }

    async fn run_in_shell(&self, shell: &str, script: &'static str) -> Result<PsOutput, DiscError> {
        let cmd_body = format!(
            "<rsp:CommandLine><rsp:Command>powershell.exe</rsp:Command>\
             <rsp:Arguments>-NoProfile</rsp:Arguments>\
             <rsp:Arguments>-NonInteractive</rsp:Arguments>\
             <rsp:Arguments>-EncodedCommand</rsp:Arguments>\
             <rsp:Arguments>{}</rsp:Arguments></rsp:CommandLine>",
            encode_command(script)
        );
        let options = "<wsman:OptionSet>\
             <wsman:Option Name=\"WINRS_CONSOLEMODE_STDIN\">TRUE</wsman:Option>\
             <wsman:Option Name=\"WINRS_SKIP_CMD_SHELL\">FALSE</wsman:Option></wsman:OptionSet>";
        let reply = self.send(ACTION_COMMAND, shell, &cmd_body, options).await?;
        let command_id = text_of(&reply, "CommandId")
            .filter(|c| safe_id(c))
            .ok_or_else(|| upstream("the host did not return a command id"))?
            .to_string();

        let recv_body = format!(
            "<rsp:Receive><rsp:DesiredStream CommandId=\"{command_id}\">stdout stderr</rsp:DesiredStream></rsp:Receive>"
        );
        let mut out = PsOutput {
            stdout: String::new(),
            stderr: String::new(),
            exit_code: 0,
        };
        let (mut bytes_out, mut bytes_err) = (Vec::new(), Vec::new());
        let mut finished = false;
        for _ in 0..MAX_POLLS {
            let xml = match self.send(ACTION_RECEIVE, shell, &recv_body, "").await {
                Ok(x) => x,
                // Nothing yet; the host timed the wait out. Poll again.
                Err(DiscError::Conflict(_)) => continue,
                Err(e) => return Err(e),
            };
            for (attrs, inner) in elements(&xml, "Stream") {
                let target = match attr(attrs, "Name") {
                    Some("stdout") => &mut bytes_out,
                    Some("stderr") => &mut bytes_err,
                    _ => continue,
                };
                let data = inner.trim();
                if !data.is_empty() {
                    let raw = STANDARD
                        .decode(data)
                        .map_err(|_| upstream("the host sent output that is not valid base64"))?;
                    target.extend_from_slice(&raw);
                }
            }
            if bytes_out.len() + bytes_err.len() > MAX_BODY {
                self.terminate(shell, &command_id).await;
                return Err(upstream(
                    "the script output is larger than 8 MiB; refusing to read it",
                ));
            }
            if let Some(code) = text_of(&xml, "ExitCode") {
                out.exit_code = code.trim().parse().unwrap_or(-1);
            }
            if elements(&xml, "CommandState")
                .iter()
                .any(|(a, _)| attr(a, "State").is_some_and(|s| s.ends_with("/Done")))
            {
                finished = true;
                break;
            }
        }
        if !finished {
            self.terminate(shell, &command_id).await;
            return Err(upstream(
                "the PowerShell script did not finish in time on the host",
            ));
        }
        out.stdout = String::from_utf8_lossy(&bytes_out).into_owned();
        out.stderr = String::from_utf8_lossy(&bytes_err).into_owned();
        Ok(out)
    }

    async fn terminate(&self, shell: &str, command_id: &str) {
        let body = format!(
            "<rsp:Signal CommandId=\"{command_id}\"><rsp:Code>{SIGNAL_TERMINATE}</rsp:Code></rsp:Signal>"
        );
        let _ = self.send(ACTION_SIGNAL, shell, &body, "").await;
    }

    async fn create_shell(&self) -> Result<String, DiscError> {
        let body = "<rsp:Shell><rsp:InputStreams>stdin</rsp:InputStreams>\
                    <rsp:OutputStreams>stdout stderr</rsp:OutputStreams></rsp:Shell>";
        let options = "<wsman:OptionSet>\
             <wsman:Option Name=\"WINRS_NOPROFILE\">TRUE</wsman:Option>\
             <wsman:Option Name=\"WINRS_CODEPAGE\">65001</wsman:Option></wsman:OptionSet>";
        let reply = self.send(ACTION_CREATE, "", body, options).await?;
        text_of(&reply, "ShellId")
            .filter(|s| safe_id(s))
            .map(str::to_string)
            .ok_or_else(|| upstream("the host did not return a shell id"))
    }

    /// One request/response. A non-200 reply is turned into the right error; a Receive that timed
    /// out on the host is `Conflict` (poll again).
    async fn send(
        &self,
        action: &str,
        shell: &str,
        body: &str,
        options: &str,
    ) -> Result<String, DiscError> {
        let selector = if shell.is_empty() {
            String::new()
        } else {
            format!(
                "<wsman:SelectorSet><wsman:Selector Name=\"ShellId\">{shell}</wsman:Selector></wsman:SelectorSet>"
            )
        };
        let envelope = format!(
            "<s:Envelope xmlns:s=\"http://www.w3.org/2003/05/soap-envelope\" \
             xmlns:wsa=\"http://schemas.xmlsoap.org/ws/2004/08/addressing\" \
             xmlns:wsman=\"http://schemas.dmtf.org/wbem/wsman/1/wsman.xsd\" \
             xmlns:rsp=\"{NS_SHELL}\">\
             <s:Header><wsa:To>{to}</wsa:To>\
             <wsman:ResourceURI s:mustUnderstand=\"true\">{RESOURCE_CMD}</wsman:ResourceURI>\
             <wsa:ReplyTo><wsa:Address s:mustUnderstand=\"true\">http://schemas.xmlsoap.org/ws/2004/08/addressing/role/anonymous</wsa:Address></wsa:ReplyTo>\
             <wsa:Action s:mustUnderstand=\"true\">{action}</wsa:Action>\
             <wsman:MaxEnvelopeSize s:mustUnderstand=\"true\">153600</wsman:MaxEnvelopeSize>\
             <wsa:MessageID>uuid:{id}</wsa:MessageID>\
             <wsman:Locale xml:lang=\"en-US\" s:mustUnderstand=\"false\"/>\
             <wsman:OperationTimeout>{OPERATION_TIMEOUT}</wsman:OperationTimeout>\
             {selector}{options}</s:Header><s:Body>{body}</s:Body></s:Envelope>",
            to = xml_escape(&self.endpoint),
            id = message_id(),
        );
        let reply = self.soap.post(envelope).await?;
        if reply.status == 200 {
            return Ok(reply.body);
        }
        Err(fault_error(reply.status, &reply.body))
    }
}

fn upstream(m: &str) -> DiscError {
    DiscError::Upstream(m.to_string())
}

/// `-EncodedCommand` takes base64 of the script as UTF-16LE.
pub fn encode_command(script: &str) -> String {
    let bytes: Vec<u8> = script
        .encode_utf16()
        .flat_map(|u| u.to_le_bytes())
        .collect();
    STANDARD.encode(bytes)
}

fn message_id() -> String {
    use rand::Rng;
    let mut r = rand::thread_rng();
    format!(
        "{:08X}-{:04X}-4{:03X}-A{:03X}-{:012X}",
        r.gen_range(0..=u32::MAX),
        r.gen_range(0..=u16::MAX),
        r.gen_range(0..0x1000u16),
        r.gen_range(0..0x1000u16),
        r.gen_range(0..0x1_0000_0000_0000u64)
    )
}

pub fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// Ids come back from the host and go into the next request; only accept plain GUID-like text.
fn safe_id(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'{' || b == b'}')
}

fn fault_error(status: u16, body: &str) -> DiscError {
    if status == 401 || status == 403 {
        return DiscError::Auth(format!(
            "the host rejected the credentials (HTTP {status}). Veyron uses WinRM over HTTPS with Basic \
             authentication: it must be enabled on the host (AllowBasic) and the account must be a local \
             administrator or a member of Hyper-V Administrators; NTLM and Kerberos are not supported"
        ));
    }
    if body.contains(FAULT_OPERATION_TIMEOUT) {
        return DiscError::Conflict("the host timed out the wait; poll again".into());
    }
    let text = text_of(body, "Text")
        .or_else(|| text_of(body, "Message"))
        .unwrap_or("");
    let snippet: String = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(200)
        .collect();
    DiscError::Upstream(format!(
        "WinRM answered HTTP {status}{}",
        if snippet.trim().is_empty() {
            String::new()
        } else {
            format!(": {}", snippet.trim())
        }
    ))
}

// ------------------------------------------------------------------ minimal XML reading
//
// WinRM replies have a fixed, small shape, so this reads elements by LOCAL name (the namespace
// prefix varies) instead of pulling in an XML crate. It is not a general XML parser: no CDATA,
// no nested elements of the same name. Anything it cannot find is reported as missing.

/// Every element with this local name: its attribute text and inner text.
fn elements<'a>(xml: &'a str, local: &str) -> Vec<(&'a str, &'a str)> {
    let mut out = Vec::new();
    let mut i = 0;
    while let Some(rel) = xml[i..].find('<') {
        let start = i + rel + 1;
        let Some(end_rel) = xml[start..].find('>') else {
            break;
        };
        let tag = &xml[start..start + end_rel];
        i = start + end_rel + 1;
        if tag.starts_with('/') || tag.starts_with('?') || tag.starts_with('!') {
            continue;
        }
        let self_closing = tag.ends_with('/');
        let name_end = tag
            .find(|c: char| c.is_whitespace() || c == '/')
            .unwrap_or(tag.len());
        let name = &tag[..name_end];
        let name_local = name.rsplit(':').next().unwrap_or(name);
        if name_local != local {
            continue;
        }
        let attrs = tag[name_end..].trim_end_matches('/');
        if self_closing {
            out.push((attrs, ""));
            continue;
        }
        // The matching close tag: `</prefix:local>` or `</local>`.
        let mut search = i;
        while let Some(c) = xml[search..].find("</") {
            let at = search + c;
            let after = &xml[at + 2..];
            let nm_end = after.find('>').unwrap_or(after.len());
            if after[..nm_end].rsplit(':').next() == Some(local) {
                out.push((attrs, &xml[i..at]));
                i = (at + 2 + nm_end + 1).min(xml.len());
                break;
            }
            search = at + 2;
        }
    }
    out
}

fn text_of<'a>(xml: &'a str, local: &str) -> Option<&'a str> {
    elements(xml, local).first().map(|(_, t)| t.trim())
}

fn attr<'a>(attrs: &'a str, name: &str) -> Option<&'a str> {
    let pat = format!("{name}=\"");
    let at = attrs.find(&pat)?;
    // Must start a token, not end another attribute name.
    if at > 0 && !attrs.as_bytes()[at - 1].is_ascii_whitespace() {
        return None;
    }
    let rest = &attrs[at + pat.len()..];
    rest.find('"').map(|e| &rest[..e])
}

#[cfg(test)]
pub(crate) mod fake {
    use super::*;
    use std::sync::Mutex;

    /// A fake WinRM host. Replies are chosen by the `Action` of each request; every envelope is
    /// kept so tests can check what was sent.
    pub struct FakeHost {
        pub sent: Mutex<Vec<String>>,
        /// Receive replies, handed out in order (the last one repeats).
        pub receives: Mutex<Vec<(u16, String)>>,
        pub create: Mutex<(u16, String)>,
        pub command: Mutex<(u16, String)>,
    }

    pub fn envelope(inner: &str) -> String {
        format!(
            "<s:Envelope xmlns:s=\"http://www.w3.org/2003/05/soap-envelope\" xmlns:rsp=\"{NS_SHELL}\"><s:Body>{inner}</s:Body></s:Envelope>"
        )
    }

    pub fn stream(name: &str, text: &str) -> String {
        format!(
            "<rsp:Stream Name=\"{name}\" CommandId=\"CID-1\">{}</rsp:Stream>",
            STANDARD.encode(text)
        )
    }

    pub fn receive_done(stdout: &str, stderr: &str, exit: i32) -> (u16, String) {
        (
            200,
            envelope(&format!(
                "<rsp:ReceiveResponse>{}{}<rsp:CommandState CommandId=\"CID-1\" State=\"{NS_SHELL}/CommandState/Done\"><rsp:ExitCode>{exit}</rsp:ExitCode></rsp:CommandState></rsp:ReceiveResponse>",
                stream("stdout", stdout),
                stream("stderr", stderr)
            )),
        )
    }

    pub fn receive_running(stdout: &str) -> (u16, String) {
        (
            200,
            envelope(&format!(
                "<rsp:ReceiveResponse>{}<rsp:CommandState CommandId=\"CID-1\" State=\"{NS_SHELL}/CommandState/Running\"/></rsp:ReceiveResponse>",
                stream("stdout", stdout)
            )),
        )
    }

    impl FakeHost {
        pub fn new(receives: Vec<(u16, String)>) -> Self {
            Self {
                sent: Mutex::new(Vec::new()),
                receives: Mutex::new(receives),
                create: Mutex::new((
                    200,
                    envelope("<rsp:Shell><rsp:ShellId>SHELL-1</rsp:ShellId></rsp:Shell>"),
                )),
                command: Mutex::new((
                    200,
                    envelope(
                        "<rsp:CommandResponse><rsp:CommandId>CID-1</rsp:CommandId></rsp:CommandResponse>",
                    ),
                )),
            }
        }
        pub fn actions(&self) -> Vec<String> {
            self.sent
                .lock()
                .unwrap()
                .iter()
                .map(|e| {
                    elements(e, "Action")
                        .first()
                        .map(|(_, t)| t.rsplit('/').next().unwrap_or("").to_string())
                        .unwrap_or_default()
                })
                .collect()
        }
    }

    impl Soap for FakeHost {
        async fn post(&self, envelope: String) -> Result<SoapReply, DiscError> {
            let action = elements(&envelope, "Action")
                .first()
                .map(|(_, t)| t.to_string())
                .unwrap_or_default();
            self.sent.lock().unwrap().push(envelope);
            let (status, body) = match action.as_str() {
                ACTION_CREATE => self.create.lock().unwrap().clone(),
                ACTION_COMMAND => self.command.lock().unwrap().clone(),
                ACTION_RECEIVE => {
                    let mut r = self.receives.lock().unwrap();
                    if r.len() > 1 {
                        r.remove(0)
                    } else {
                        r[0].clone()
                    }
                }
                _ => (200, envelope_empty()),
            };
            Ok(SoapReply { status, body })
        }
    }

    fn envelope_empty() -> String {
        envelope("")
    }
}

#[cfg(test)]
mod tests {
    use super::fake::*;
    use super::*;

    const SCRIPT: &str = "Write-Output 'hi'";

    #[tokio::test]
    async fn a_run_creates_a_shell_sends_the_encoded_script_reads_output_and_deletes_the_shell() {
        let host = FakeHost::new(vec![receive_done("hi\r\n", "", 0)]);
        let w = WinRm::new(host, "https://hv.example.com:5986/");
        let out = w.run_ps(SCRIPT).await.unwrap();
        assert_eq!(out.stdout, "hi\r\n");
        assert_eq!(out.exit_code, 0);
        assert_eq!(w.soap.actions(), ["Create", "Command", "Receive", "Delete"]);
        let sent = w.soap.sent.lock().unwrap();
        assert!(sent[0].contains("<wsa:To>https://hv.example.com:5986/wsman</wsa:To>"));
        // The command carries exactly the fixed script, UTF-16LE base64 encoded, and nothing else.
        assert!(sent[1].contains(&format!(
            "<rsp:Arguments>{}</rsp:Arguments>",
            encode_command(SCRIPT)
        )));
        assert!(sent[1].contains("<rsp:Command>powershell.exe</rsp:Command>"));
        // The shell id from the host is used as the selector for later calls.
        assert!(sent[2].contains("<wsman:Selector Name=\"ShellId\">SHELL-1</wsman:Selector>"));
        assert!(sent[3].contains("<wsman:Selector Name=\"ShellId\">SHELL-1</wsman:Selector>"));
    }

    #[test]
    fn the_encoding_is_base64_of_utf16le() {
        // "A" is 0x41 0x00 in UTF-16LE.
        assert_eq!(encode_command("A"), STANDARD.encode([0x41u8, 0x00]));
    }

    #[tokio::test]
    async fn output_arrives_over_several_receives() {
        let host = FakeHost::new(vec![
            receive_running("[{\"a\":"),
            receive_done("1}]", "", 0),
        ]);
        let out = WinRm::new(host, "https://h").run_ps(SCRIPT).await.unwrap();
        assert_eq!(out.stdout, "[{\"a\":1}]");
    }

    #[tokio::test]
    async fn a_host_that_times_out_a_receive_is_polled_again() {
        let timeout = (
            500,
            envelope(
                "<s:Fault><s:Reason><s:Text>The WS-Management service cannot complete the operation within the time specified (2150858793)</s:Text></s:Reason></s:Fault>",
            ),
        );
        let host = FakeHost::new(vec![timeout, receive_done("ok", "", 0)]);
        let out = WinRm::new(host, "https://h").run_ps(SCRIPT).await.unwrap();
        assert_eq!(out.stdout, "ok");
    }

    #[tokio::test]
    async fn a_script_that_never_finishes_is_terminated_and_reported() {
        let host = FakeHost::new(vec![receive_running("")]);
        let w = WinRm::new(host, "https://h");
        let e = w.run_ps(SCRIPT).await.unwrap_err();
        assert!(matches!(e, DiscError::Upstream(m) if m.contains("did not finish")));
        let acts = w.soap.actions();
        assert!(acts.contains(&"Signal".to_string()), "{acts:?}");
        assert_eq!(acts.last().unwrap(), "Delete");
    }

    #[tokio::test]
    async fn http_401_says_basic_auth_is_needed() {
        let host = FakeHost::new(vec![receive_done("", "", 0)]);
        *host.create.lock().unwrap() = (401, String::new());
        let e = WinRm::new(host, "https://h")
            .run_ps(SCRIPT)
            .await
            .unwrap_err();
        match e {
            DiscError::Auth(m) => assert!(m.contains("Basic") && m.contains("NTLM")),
            other => panic!("{other:?}"),
        }
    }

    #[tokio::test]
    async fn a_soap_fault_is_a_short_single_line_upstream_error() {
        let host = FakeHost::new(vec![receive_done("", "", 0)]);
        *host.create.lock().unwrap() = (
            500,
            envelope(
                "<s:Fault><s:Reason><s:Text xml:lang=\"en-US\">Access is denied.\nSecond line</s:Text></s:Reason></s:Fault>",
            ),
        );
        let e = WinRm::new(host, "https://h")
            .run_ps(SCRIPT)
            .await
            .unwrap_err();
        match e {
            DiscError::Upstream(m) => {
                assert!(m.contains("HTTP 500") && m.contains("Access is denied"));
                assert!(!m.contains('\n'));
            }
            other => panic!("{other:?}"),
        }
    }

    #[tokio::test]
    async fn ids_from_the_host_are_checked_before_they_are_reused() {
        let host = FakeHost::new(vec![receive_done("", "", 0)]);
        *host.create.lock().unwrap() = (
            200,
            envelope("<rsp:Shell><rsp:ShellId>a</wsman:Selector><x/></rsp:ShellId></rsp:Shell>"),
        );
        assert!(WinRm::new(host, "https://h").run_ps(SCRIPT).await.is_err());
    }

    #[tokio::test]
    async fn oversized_output_is_refused() {
        let big = "a".repeat(MAX_BODY / 2 + 1);
        let host = FakeHost::new(vec![receive_running(&big), receive_running(&big)]);
        let e = WinRm::new(host, "https://h")
            .run_ps(SCRIPT)
            .await
            .unwrap_err();
        assert!(matches!(e, DiscError::Upstream(m) if m.contains("8 MiB")));
    }

    #[test]
    fn elements_are_found_by_local_name_whatever_the_prefix() {
        let x = "<a:Root><b:Stream Name=\"stdout\" X=\"1\">QQ==</b:Stream><Stream Name=\"stderr\"/><c:Other>no</c:Other></a:Root>";
        let s = elements(x, "Stream");
        assert_eq!(s.len(), 2);
        assert_eq!(attr(s[0].0, "Name"), Some("stdout"));
        assert_eq!(s[0].1, "QQ==");
        assert_eq!(attr(s[1].0, "Name"), Some("stderr"));
        assert_eq!(attr(s[0].0, "ame"), None);
        assert_eq!(text_of(x, "Other"), Some("no"));
        assert_eq!(text_of(x, "Missing"), None);
    }
}
