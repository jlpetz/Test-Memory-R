use std::path::Path;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use windows::Foundation::TypedEventHandler;
use windows::Media::Core::MediaSource;
use windows::Media::Playback::{MediaPlayer, MediaPlayerFailedEventArgs};
use windows::Storage::StorageFile;
use windows::Win32::Foundation::{E_FAIL, ERROR_TIMEOUT};
use windows::Win32::Media::Audio::{PlaySoundW, SND_ALIAS, SND_NODEFAULT, SND_SYNC};
use windows::Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize};
use windows::core::{Error, HSTRING, w};

use super::ACTION_LIMIT;
use crate::frontend::RunStatus;
use crate::notification_settings::{SoundChoice, check_sound};

/// Play the Windows chime for the first counted error (`None`) or a final verdict in TMR's application audio session.
/// The real run and the native Demo both call this on a background thread. It returns when playback finishes.
pub fn play_notification_chime(status: Option<RunStatus>) -> bool {
    let alias = match status {
        None | Some(RunStatus::Failed) => w!("SystemHand"),
        Some(RunStatus::Passed) => w!("SystemAsterisk"),
        Some(RunStatus::Interrupted | RunStatus::NotRun) => w!("SystemExclamation"),
    };
    // SAFETY: the system-event aliases are static, nul-terminated UTF-16 strings. SND_ALIAS takes no module handle.
    unsafe { PlaySoundW(alias, None, SND_ALIAS | SND_SYNC | SND_NODEFAULT).as_bool() }
}

/// Play this event's selected sound on the calling background thread. GUI Settings and the real run use the same player.
pub fn preview_notification_sound(choice: SoundChoice, status: Option<RunStatus>) -> Result<(), String> {
    match choice {
        SoundChoice::Off => Ok(()),
        SoundChoice::BuiltIn => {
            if play_notification_chime(status) {
                Ok(())
            } else {
                Err("Windows couldn't play the configured system chime".into())
            }
        }
        SoundChoice::File(path) => {
            check_sound(&path)?;
            play_file(&path).map_err(|e| format!("{}: {e}", path.display()))
        }
    }
}

fn play_file(path: &Path) -> windows::core::Result<()> {
    // SAFETY: this worker needs the Windows Runtime. Every successful call, including S_FALSE, has one matching uninitialize below.
    unsafe { RoInitialize(RO_INIT_MULTITHREADED) }?;
    let result = play_in_apartment(path);
    // SAFETY: all WinRT players, sources, callbacks and operations owned by this thread have gone out of scope.
    unsafe { RoUninitialize() };
    result
}

fn play_in_apartment(path: &Path) -> windows::core::Result<()> {
    let deadline = Instant::now() + ACTION_LIMIT;
    let opening = StorageFile::GetFileFromPathAsync(&HSTRING::from(path.as_os_str()))?;
    // WinRT AsyncStatus::Started is zero. Retrieve StorageFile in the calling apartment, including when the operation completes at once.
    while opening.Status()?.0 == 0 {
        if Instant::now() >= deadline {
            let _ = opening.Cancel();
            return Err(timeout());
        }
        thread::sleep(Duration::from_millis(10));
    }
    let file = opening.GetResults()?;
    let source = MediaSource::CreateFromStorageFile(&file)?;
    let player = MediaPlayer::new()?;
    let play = || -> windows::core::Result<()> {
        let (finished, events) = mpsc::channel();
        let failed = finished.clone();
        // Each handler owns only a sender. Closing the player releases its handlers even when opening or playback fails.
        player.MediaEnded(&TypedEventHandler::new(move |_, _| {
            let _ = finished.send(Ok(()));
            Ok(())
        }))?;
        player.MediaFailed(&TypedEventHandler::<MediaPlayer, MediaPlayerFailedEventArgs>::new(move |_, args| {
            let error = match args.as_ref() {
                Some(info) => Error::new(info.ExtendedErrorCode().unwrap_or(E_FAIL), info.ErrorMessage().unwrap_or_default().to_string()),
                None => Error::new(E_FAIL, "Windows could not play the sound"),
            };
            let _ = failed.send(Err(error));
            Ok(())
        }))?;
        // Notifications do not take over the user's system media keys.
        player.CommandManager()?.SetIsEnabled(false)?;
        player.SetSource(&source)?;
        player.Play()?;
        events.recv_timeout(deadline.saturating_duration_since(Instant::now())).map_err(|_| timeout())?
    };
    let result = play();
    let close_player = player.Close();
    let close_source = source.Close();
    result.and(close_player).and(close_source)
}

fn timeout() -> Error {
    Error::new(ERROR_TIMEOUT.to_hresult(), format!("Playback reached its {}-second limit", ACTION_LIMIT.as_secs()))
}
