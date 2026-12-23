use super::{Driver, Result, ensure, unique};
use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::Duration,
};

const BYTES: usize = 4 * 1024 * 1024;
const BLOCK: usize = 16 * 1024;
struct LocalServer {
    url: String,
    stop: Arc<AtomicBool>,
    thread: Option<thread::JoinHandle<()>>,
}
impl LocalServer {
    fn start() -> Result<Self> {
        let socket = TcpListener::bind(("127.0.0.1", 0))?;
        socket.set_nonblocking(true)?;
        let url = format!("http://{}/{}.txt", socket.local_addr()?, unique()?);
        let stop = Arc::<AtomicBool>::default();
        let done = stop.clone();
        let thread = thread::Builder::new()
            .name("loopback".into())
            .spawn(move || {
                while !done.load(Ordering::Relaxed) {
                    match socket.accept() {
                        Ok((stream, _)) => {
                            // A cancelled or paused download may close its socket.
                            let _ = respond(stream, &done);
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                            thread::sleep(Duration::from_millis(12))
                        }
                        Err(_) => break,
                    }
                }
            })?;
        Ok(Self {
            url,
            stop,
            thread: Some(thread),
        })
    }
}
impl Drop for LocalServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}
fn respond(mut stream: TcpStream, stop: &AtomicBool) -> Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(2)))?;
    stream.set_write_timeout(Some(Duration::from_secs(2)))?;
    let mut request = BufReader::new((&stream).take(8192));
    let mut start = 0;
    let mut line = String::new();
    if request.read_line(&mut line)? == 0 {
        return Ok(());
    }
    let no_response = line.starts_with("GET /sem-resposta ");
    loop {
        line.clear();
        if request.read_line(&mut line)? == 0 || line.trim().is_empty() {
            break;
        }
        if let Some(range) = line.to_lowercase().strip_prefix("range: bytes=")
            && let Some((offset, _)) = range.split_once('-')
        {
            start = offset.parse::<usize>()?;
        }
    }
    if no_response {
        // Exercise the real WebView2 error page before a direct attachment.
        return Ok(());
    }
    ensure(start < BYTES, "intervalo inválido")?;
    let status = if start > 0 {
        format!(
            "206 Partial Content\r\nContent-Range: bytes {start}-{}/{BYTES}",
            BYTES - 1
        )
    } else {
        "200 OK".to_owned()
    };
    write!(
        stream,
        "HTTP/1.1 {status}\r\nContent-Type: application/octet-stream\r\nContent-Disposition: attachment\r\nAccept-Ranges: bytes\r\nETag: \"vh-test\"\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        BYTES - start
    )?;
    let mut block = [0u8; BLOCK];
    while start < BYTES && !stop.load(Ordering::Relaxed) {
        let take = BLOCK.min(BYTES - start);
        for (i, b) in block[..take].iter_mut().enumerate() {
            *b = ((start + i) % 251) as u8
        }
        stream.write_all(&block[..take])?;
        start += take;
        thread::sleep(Duration::from_millis(9))
    }
    Ok(())
}

impl Driver {
    pub(super) fn normal_download(&self) -> Result<()> {
        let server = LocalServer::start()?;
        let original_url = self.ui(|b| Ok(b.current().url.clone()))?;
        let url = server.url.clone();
        self.ui(move |b| b.navigate(&url))?;
        self.until("pedido de transferência", |b| b.downloads.count(None) == 1)?;
        self.ui(move |b| {
            ensure(
                b.current().url == original_url,
                "endereço do arquivo substituiu a origem da página",
            )?;
            ensure(
                b.panel == crate::Panel::Page && !b.current().home(),
                "o pedido cobriu o documento de origem",
            )
        })?;
        self.command(24)?;
        let path = std::env::temp_dir().join(format!("{}.txt", unique()?));
        let target = path.clone();
        let id = self.ui(move |b| {
            let row = b
                .downloads
                .rows(None)
                .into_iter()
                .next()
                .ok_or("download ausente")?;
            ensure(row.pending && !target.exists(), "pedido sem confirmação")?;
            b.downloads.save_confirmed(row.id, None, &target)?;
            Ok(row.id)
        })?;
        self.until("progresso", |b| {
            b.downloads
                .rows(None)
                .iter()
                .any(|r| r.progress > 0 && r.progress < 100)
        })?;
        self.ui(move |b| b.downloads.action(id, None, true, &b.window))?;
        self.until("pausa", |b| {
            b.downloads
                .rows(None)
                .iter()
                .any(|r| r.primary == "Retomar")
                && !b.downloads.running(None)
        })?;
        self.command(11)?;
        self.ui(move |b| b.downloads.action(id, None, true, &b.window))?;
        self.until("transferência em segundo plano", |b| {
            b.panel == crate::Panel::Page
                && b.downloads.running(None)
                && b.progress_at
                    .is_some_and(|due| due > std::time::Instant::now() + Duration::from_secs(3))
        })?;
        self.until("conclusão em segundo plano", |b| {
            !b.downloads.has_active(None)
        })?;
        self.command(24)?;
        let bytes = fs::read(&path)?;
        fs::remove_file(path)?;
        ensure(
            bytes.len() == BYTES && bytes.iter().enumerate().all(|(i, v)| *v == (i % 251) as u8),
            "integridade dos bytes",
        )?;
        self.command(28)?;
        self.command(11)?;
        self.command(1)?;
        let url = server.url.clone();
        self.ui(move |b| b.navigate(&url))?;
        self.until("cancelamento pendente", |b| {
            b.downloads.count(None) == 1 && b.panel == crate::Panel::Downloads
        })?;
        self.command(11)?;
        self.ui(|b| {
            ensure(
                b.current().home() && !b.current().visible,
                "início após anexo direto",
            )
        })?;
        self.ui(|b| {
            let row = b
                .downloads
                .rows(None)
                .pop()
                .ok_or("download para cancelar")?;
            b.downloads.action(row.id, None, false, &b.window)?;
            ensure(!b.downloads.has_active(None), "transferência não cancelada")
        })?;
        self.until("liberação da WebView sem página", |b| {
            b.current().view.is_none()
        })?;
        let url = server.url.clone();
        self.ui(move |b| b.navigate(&url))?;
        self.until("novo download", |b| b.downloads.count(None) == 1)?;
        let path = std::env::temp_dir().join(format!("{}.txt", unique()?));
        let target = path.clone();
        let (id, stage) = self.ui(move |b| {
            let row = b
                .downloads
                .rows(None)
                .into_iter()
                .next()
                .ok_or("novo pedido")?;
            b.downloads.save_confirmed(row.id, None, &target)?;
            Ok((
                row.id,
                b.downloads
                    .test_stage(row.id)
                    .ok_or("pasta intermediária")?,
            ))
        })?;
        self.until("cancelamento em curso", move |b| {
            b.downloads
                .rows(None)
                .iter()
                .any(|r| r.id == id && r.progress > 0 && r.progress < 100)
        })?;
        ensure(
            stage.is_dir() && !path.exists(),
            "publicação antes do término",
        )?;
        self.ui(move |b| b.downloads.action(id, None, false, &b.window))?;
        let end = std::time::Instant::now() + Duration::from_secs(4);
        while stage.exists() && std::time::Instant::now() < end {
            thread::sleep(Duration::from_millis(80))
        }
        ensure(
            !stage.exists() && !path.exists(),
            "resíduo após cancelar durante a gravação",
        )?;
        self.command(2)?;
        self.command(1)?;
        let offline = url::Url::parse(&server.url)?.join("/sem-resposta")?;
        self.ui(move |b| b.navigate(offline.as_str()))?;
        self.until("página de erro local", |b| {
            !b.current().loading && b.current().page.error_page()
        })?;
        let after_failure = server.url.clone();
        self.ui(move |b| b.navigate(&after_failure))?;
        self.until("novo pedido após falha de rede", |b| {
            b.current().downloading && b.downloads.pending(None)
        })?;
        self.ui(|b| {
            ensure(
                b.current().home() && b.panel == crate::Panel::Downloads,
                "anexo direto ficou oculto pela página de erro",
            )?;
            let row = b
                .downloads
                .rows(None)
                .into_iter()
                .find(|r| r.pending)
                .ok_or("pedido após falha de rede")?;
            b.downloads.action(row.id, None, false, &b.window)
        })?;
        self.until("liberação do controle após falha de rede", |b| {
            b.current().view.is_none() && !b.downloads.has_active(None)
        })?;
        self.command(11)?;
        let disguised = url::Url::parse(&server.url)?.join("/vh-selftest-foto.jpg.cmd")?;
        self.ui(move |b| b.navigate(disguised.as_str()))?;
        self.until("VectraSecurity • anexo disfarçado", |b| {
            b.panel == crate::Panel::Downloads
                && b.current().view.is_none()
                && !b.downloads.has_active(None)
                && b.downloads.rows(None).first().is_some_and(|r| {
                    !r.pending && r.primary.is_empty() && r.detail.contains("extensão disfarçada")
                })
        })?;
        println!("VectraSecurity recusou o anexo disfarçado sem reservar transferência.");
        self.command(2)?;
        println!(
            "Download local de 4 MiB, painel direto mesmo após erro de rede, progresso, pausa, retomada, integridade, limpeza e cancelamento confirmados."
        );
        Ok(())
    }
}
