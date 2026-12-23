//! Opt-in live test. No sign-in, third-party clicks, raw page output or saved profile.
use super::{Driver, Duration, Instant, Result, ensure, mpsc, thread};
use serde_json::Value;
use std::collections::HashSet;

// Sample only aggregate player state. Distinguish playable content from a
// static thumbnail, a buffering ad and an unrelated network block.
const PLAYER: &str = r#"(() => {
    if (location.origin !== 'https://www.youtube.com' || location.pathname !== '/watch') return null;
    const box = document.querySelector('#movie_player');
    const video = box?.querySelector('video.html5-main-video');
    if (!video) return null;
    const ad = box.matches('.ad-showing,.ad-interrupting');
    const visible = selector => Array.from(document.querySelectorAll(selector)).some(el =>
        el.offsetWidth && el.offsetHeight && el.checkVisibility({checkOpacity:true,checkVisibilityCSS:true}));
    return {
        id: new URL(location.href).searchParams.get('v'),
        ad, playing: !video.paused && !video.ended && video.readyState >= 2,
        time: video.currentTime, duration: video.duration,
        promo: visible('#player-ads ytd-ad-slot-renderer, ytd-promoted-sparkles-web-renderer, .ytp-ad-overlay-container .ytp-ad-overlay-image, ytd-in-feed-ad-layout-renderer'),
        skip: visible('#movie_player .ytp-skip-ad-button, #movie_player .ytp-ad-skip-button, #movie_player .ytp-ad-skip-button-modern')
    };
})()"#;
const SEEK: &str = r#"(() => {
    if (location.origin !== 'https://www.youtube.com') return false;
    const v = document.querySelector('#movie_player:not(.ad-showing):not(.ad-interrupting) video.html5-main-video');
    if (!v || !Number.isFinite(v.duration) || v.duration < 60 || v.paused) return false;
    v.currentTime = Math.min(v.duration * .51, 605);
    return true;
})()"#;

impl Driver {
    fn player(&self) -> Result<Value> {
        let (tx, rx) = mpsc::channel();
        self.ui(move |b| {
            let v = b.current().view.as_ref().ok_or("Player sem WebView")?;
            v.evaluate_script_with_callback(PLAYER, move |raw| {
                let _ = tx.send(serde_json::from_str::<Value>(&raw).ok());
            })?;
            Ok(())
        })?;
        Ok(rx
            .recv_timeout(Duration::from_secs(3))?
            .unwrap_or(Value::Null))
    }

    pub(super) fn live_youtube(&self, visible: bool) -> Result<()> {
        ensure(visible, "teste online exige a segunda tela")?;
        self.ui(|b| {
            b.tabs[b.active].muted = true;
            Ok(())
        })?;
        let mut distinct = HashSet::new();
        let mut total_ads = 0;
        let mut successful = 0;
        let mut seeks = 0;
        let mut failed = 0;
        let steps = [
            ("LcmT38ZPTjg", 0),
            ("LcmT38ZPTjg", 5),
            ("TQAa2CiXruo", 0),
            ("TQAa2CiXruo", 5),
            ("LcmT38ZPTjg", 3),
            ("TQAa2CiXruo", 4),
            ("Pt_EbSwgoTU", 0),
            ("Pt_EbSwgoTU", 5),
            ("862VYr1apsE", 0),
            ("862VYr1apsE", 5),
            ("_tA8tGoXG9M", 0),
            ("_tA8tGoXG9M", 5),
        ];
        for (id, cmd) in steps {
            if cmd == 0 {
                self.ui(move |b| b.navigate(&format!("https://www.youtube.com/watch?v={id}")))?;
            } else {
                self.command(cmd)?;
            }
            let start = Instant::now();
            let mut samples = 0;
            let mut ads = 0;
            let mut promos = 0;
            let mut skips = 0;
            let mut progress = 0;
            let mut previous = None;
            let mut sought = false;
            let mut seeked = false;
            let mut duration = 0.;
            while start.elapsed() < Duration::from_secs(12) {
                thread::sleep(Duration::from_millis(250));
                let p = self.player()?;
                if p["id"].as_str() != Some(id) {
                    continue;
                }
                samples += 1;
                promos += usize::from(p["promo"] == true);
                skips += usize::from(p["skip"] == true);
                if p["ad"] == true {
                    ads += 1;
                    previous = None;
                    continue;
                }
                if p["playing"] != true {
                    continue;
                }
                if let Some(at) = p["time"].as_f64() {
                    if previous.is_some_and(|last| at > last && at - last < 2.) {
                        progress += 1;
                    }
                    previous = Some(at);
                    duration = p["duration"].as_f64().unwrap_or(0.);
                    if sought && at >= (duration * 0.51).min(605.) - 1. {
                        seeked = true;
                    }
                    if cmd != 5 && !sought && progress >= 6 && duration >= 60. {
                        sought = self.evaluate(SEEK)?;
                    }
                }
                if start.elapsed() >= Duration::from_secs(8) && progress >= 10 {
                    break;
                }
            }
            let blocks = self.ui(|b| Ok(b.current().page.blocked()))?;
            println!(
                "{id} cmd={cmd} amostras={samples} avanço={progress} duração={duration:.0}s salto={seeked} anúncio={ads} pular={skips} promoção={promos} bloqueios_rede={blocks}"
            );
            if progress > 0 {
                distinct.insert(id);
                successful += 1;
            } else {
                failed += 1;
            }
            total_ads += ads;
            seeks += usize::from(seeked);
        }
        println!(
            "Vídeos distintos={} etapas={successful} saltos={seeks} amostras_com_anúncio={total_ads} sem_progresso={failed}",
            distinct.len()
        );
        ensure(
            failed == 0 && total_ads == 0 && seeks > 0,
            "verifique a reprodução, os saltos e os anúncios da rodada",
        )
    }
}
