//! One isolated WebView2 user data folder and browser per private tab.

mod storage;
#[cfg(test)]
mod tests;

use crate::Result;
use std::{
    marker::PhantomData,
    path::{Path, PathBuf},
    rc::Rc,
    sync::mpsc::{self, Sender},
    thread::{self, JoinHandle},
};
use storage::Lease;
use webview2_com::{
    CoreWebView2EnvironmentOptions, CreateCoreWebView2EnvironmentCompletedHandler,
    Microsoft::Web::WebView2::Win32::*, take_pwstr, wait_with_pump,
};
use windows::{
    Win32::{
        Foundation::{E_POINTER, E_UNEXPECTED},
        System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize},
    },
    core::{BOOL, GUID, HSTRING, Interface, PCWSTR, PWSTR},
};
use wry::{WebView, WebViewBuilder, WebViewBuilderExtWindows, WebViewExtWindows};

fn new_id() -> Result<String> {
    Ok(format!("{:032x}", GUID::new()?.to_u128()))
}

pub struct Sessions {
    root: PathBuf,
    worker: Option<std::io::Result<Worker>>,
}

struct Worker {
    tx: Sender<Option<Lease>>,
    thread: JoinHandle<bool>,
    stop_sent: Option<bool>,
}

impl Worker {
    fn start(root: &Path) -> std::io::Result<Self> {
        let (tx, rx) = mpsc::channel();
        let path = root.to_path_buf();
        let thread = thread::Builder::new()
            .name("private-cleanup".into())
            .spawn(move || storage::clean(&path, rx))?;
        Ok(Self {
            tx,
            thread,
            stop_sent: None,
        })
    }
}

impl Sessions {
    pub fn new(root: PathBuf) -> Self {
        let worker = storage::needs_recovery(&root).then(|| Worker::start(&root));
        Self { root, worker }
    }

    fn sender(&mut self) -> Result<Sender<Option<Lease>>> {
        let worker = self.worker.get_or_insert_with(|| Worker::start(&self.root));
        let Ok(worker) = worker else {
            return Err("Limpeza de sessões privadas indisponível".into());
        };
        if worker.stop_sent.is_some() || worker.thread.is_finished() {
            return Err("Processo de limpeza encerrado".into());
        }
        Ok(worker.tx.clone())
    }

    pub fn create(&mut self, args: &str) -> Result<Session> {
        // Loader overrides can redirect the profile, add remote debugging or
        // change the runtime before the first environment can be inspected.
        if [
            "WEBVIEW2_USER_DATA_FOLDER",
            "WEBVIEW2_BROWSER_EXECUTABLE_FOLDER",
            "WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS",
            "WEBVIEW2_PIPE_FOR_SCRIPT_DEBUGGER",
            "WEBVIEW2_WAIT_FOR_SCRIPT_DEBUGGER",
        ]
        .iter()
        .any(|key| std::env::var_os(key).is_some_and(|value| !value.is_empty()))
        {
            return Err("Configuração externa incompatível com o modo privado".into());
        }
        let tx = self.sender()?;
        let apartment = Apartment::enter()?;
        let name = new_id()?;
        let lease = Lease::create(&self.root, &name)?;
        let path = lease.data();
        let cleanup = Cleanup {
            lease: Some(lease),
            tx,
        };
        let environment = environment(&path, args)?;
        // Wry otherwise silently falls back to a non-private controller.
        environment.cast::<ICoreWebView2Environment10>()?;
        check_folder(&environment, &path)?;
        Ok(Session {
            environment,
            cleanup,
            name,
            _apartment: apartment,
        })
    }

    /// Signal once, after dropping the last controller. The STA must keep
    /// processing Windows messages until WebView2 releases its profiles.
    pub fn shutdown_ready(&mut self) -> bool {
        let Some(Ok(worker)) = self.worker.as_mut() else {
            return true;
        };
        worker
            .stop_sent
            .get_or_insert_with(|| worker.tx.send(None).is_ok());
        worker.thread.is_finished()
    }

    /// Also handles an external event-loop shutdown or tests without a UI.
    pub fn finish(&mut self) -> bool {
        self.shutdown_ready();
        let Some(worker) = self.worker.take() else {
            return true;
        };
        let Ok(worker) = worker else {
            return false;
        };
        worker.thread.join().unwrap_or(false) && worker.stop_sent == Some(true)
    }
}

// The first tab can be private, before Wry initializes COM on the UI thread.
struct Apartment(PhantomData<Rc<()>>);

impl Apartment {
    fn enter() -> Result<Self> {
        // SAFETY: UI thread with a message loop. S_FALSE also needs balancing.
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()? };
        Ok(Self(PhantomData))
    }
}

impl Drop for Apartment {
    fn drop(&mut self) {
        // SAFETY: !Send guarantees destruction on the initializing thread.
        unsafe { CoUninitialize() };
    }
}

struct Cleanup {
    lease: Option<Lease>,
    tx: Sender<Option<Lease>>,
}

impl Drop for Cleanup {
    fn drop(&mut self) {
        // A disconnected worker is reported by finish(). The on-disk marker
        // remains available for recovery even if creation failed midway.
        let _ = self.tx.send(self.lease.take());
    }
}

/// The owning tab must drop its WebView first. Field order then releases COM
/// before cleanup is queued, including on errors during initialization.
pub struct Session {
    environment: ICoreWebView2Environment,
    cleanup: Cleanup,
    name: String,
    _apartment: Apartment,
}

impl Session {
    pub fn configure<'a>(&self, builder: WebViewBuilder<'a>) -> WebViewBuilder<'a> {
        builder
            .with_environment(self.environment.clone())
            .with_profile_name(&self.name)
            .with_incognito(true)
    }

    /// Must run on the newly built, still blank view before any navigation.
    pub fn verify(&mut self, view: &WebView) -> Result<()> {
        let lease = self.cleanup.lease.as_mut().ok_or("Sessão encerrada")?;
        let core = view.webview();
        // SAFETY: live controller and profile on this STA. Each getter gets
        // valid writable storage and each allocated string is freed once.
        unsafe {
            let mut pid = 0;
            core.BrowserProcessId(&mut pid)?;
            lease.record_process(pid)?;
            let actual = core.cast::<ICoreWebView2_2>()?.Environment()?;
            check_folder(&actual, &lease.data())?;
            let profile = core.cast::<ICoreWebView2_13>()?.Profile()?;
            let mut private = BOOL::default();
            profile.IsInPrivateModeEnabled(&mut private)?;
            let mut name = PWSTR::null();
            profile.ProfileName(&mut name)?;
            if !take_pwstr(name).eq_ignore_ascii_case(&self.name) || !private.as_bool() {
                return Err("Perfil InPrivate não confirmado".into());
            }

            // DownloadStarting may arrive after the network transfer has
            // begun. Keep even the runtime's pre-consent default inside this
            // lease, never in the user's regular Downloads folder.
            let pending = lease.prepare_pending()?;
            profile.SetDefaultDownloadFolderPath(&HSTRING::from(pending.as_path()))?;
            let mut actual_path = PWSTR::null();
            profile.DefaultDownloadFolderPath(&mut actual_path)?;
            if Path::new(&take_pwstr(actual_path)) != pending {
                return Err("Destino temporário privado não confirmado".into());
            }

            let tracking = profile.cast::<ICoreWebView2Profile3>()?;
            tracking.SetPreferredTrackingPreventionLevel(
                COREWEBVIEW2_TRACKING_PREVENTION_LEVEL_STRICT,
            )?;
            let mut level = COREWEBVIEW2_TRACKING_PREVENTION_LEVEL_NONE;
            tracking.PreferredTrackingPreventionLevel(&mut level)?;
            let forms = profile.cast::<ICoreWebView2Profile6>()?;
            forms.SetIsPasswordAutosaveEnabled(false)?;
            forms.SetIsGeneralAutofillEnabled(false)?;
            let mut password = BOOL::from(true);
            let mut autofill = BOOL::from(true);
            forms.IsPasswordAutosaveEnabled(&mut password)?;
            forms.IsGeneralAutofillEnabled(&mut autofill)?;
            if level != COREWEBVIEW2_TRACKING_PREVENTION_LEVEL_STRICT
                || password.as_bool()
                || autofill.as_bool()
            {
                return Err("Proteções do perfil privado não confirmadas".into());
            }
        }
        Ok(())
    }
}

fn check_folder(environment: &ICoreWebView2Environment, expected: &Path) -> Result<()> {
    let mut value = PWSTR::null();
    // SAFETY: getter returns a CoTaskMem string on success.
    unsafe {
        environment
            .cast::<ICoreWebView2Environment7>()?
            .UserDataFolder(&mut value)?
    };
    if Path::new(&take_pwstr(value)) != expected {
        return Err("Pasta privada não confirmada".into());
    }
    Ok(())
}

fn environment(path: &Path, args: &str) -> Result<ICoreWebView2Environment> {
    let (tx, rx) = mpsc::channel();
    let options: ICoreWebView2EnvironmentOptions = CoreWebView2EnvironmentOptions::default().into();
    let folder = HSTRING::from(path.to_str().ok_or("Pasta privada inválida")?);
    // SAFETY: initialized STA. Input strings live through the call, and the
    // completion handler owns the channel, without borrowing any UI state.
    unsafe {
        options.SetAllowSingleSignOnUsingOSPrimaryAccount(false)?;
        if !args.is_empty() {
            options.SetAdditionalBrowserArguments(&HSTRING::from(args))?;
        }
        options
            .cast::<ICoreWebView2EnvironmentOptions2>()?
            .SetExclusiveUserDataFolderAccess(true)?;
        // Custom reporting suppresses automatic submission to Microsoft.
        options
            .cast::<ICoreWebView2EnvironmentOptions3>()?
            .SetIsCustomCrashReportingEnabled(true)?;
        options
            .cast::<ICoreWebView2EnvironmentOptions5>()?
            .SetEnableTrackingPrevention(true)?;
        options
            .cast::<ICoreWebView2EnvironmentOptions6>()?
            .SetAreBrowserExtensionsEnabled(false)?;
        CreateCoreWebView2EnvironmentWithOptions(
            PCWSTR::null(),
            &folder,
            &options,
            &CreateCoreWebView2EnvironmentCompletedHandler::create(Box::new(move |status, env| {
                let result = status.and_then(|()| env.ok_or_else(|| E_POINTER.into()));
                tx.send(result).map_err(|_| E_UNEXPECTED.into())
            })),
        )?;
    }
    Ok(wait_with_pump(rx)??)
}
