use std::fs::File;
use std::path::Path;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use windows::Foundation::TypedEventHandler;
use windows::Media::Core::MediaSource;
use windows::Media::Playback::{MediaPlaybackItem, MediaPlayer, MediaPlayerFailedEventArgs};
use windows::Storage::StorageFile;
use windows::Storage::Streams::IRandomAccessStreamWithContentType;
use windows::Win32::Foundation::{E_FAIL, ERROR_TIMEOUT, HANDLE};
use windows::Win32::Media::Audio::{PlaySoundW, SND_ALIAS, SND_NODEFAULT, SND_SYNC};
use windows::Win32::System::WinRT::Storage::IUnbufferedFileHandleProvider;
use windows::Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize};
use windows::core::{Error, HSTRING, Interface, w};

use super::ACTION_LIMIT;
use crate::frontend::RunStatus;
use crate::notification_settings::{SoundChoice, check_sound_handle, open_sound};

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
    play(choice, status, &|| true)
}

pub(super) fn play(choice: SoundChoice, status: Option<RunStatus>, active: &dyn Fn() -> bool) -> Result<(), String> {
    if !active() {
        return Ok(());
    }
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
            let selected = open_sound(&path)?;
            play_file(&path, &selected, active).map_err(|e| format!("{}: {e}", path.display()))
        }
    }
}

fn play_file(path: &Path, selected: &File, active: &dyn Fn() -> bool) -> windows::core::Result<()> {
    // SAFETY: this worker needs the Windows Runtime. Every successful call, including S_FALSE, has one matching uninitialize below.
    unsafe { RoInitialize(RO_INIT_MULTITHREADED) }?;
    let result = play_in_apartment(path, selected, active);
    // SAFETY: all WinRT players, sources, callbacks and operations owned by this thread have gone out of scope.
    unsafe { RoUninitialize() };
    result
}

fn play_in_apartment(path: &Path, selected: &File, active: &dyn Fn() -> bool) -> windows::core::Result<()> {
    let deadline = Instant::now() + ACTION_LIMIT;
    let opening = StorageFile::GetFileFromPathAsync(&HSTRING::from(path.as_os_str()))?;
    if !wait_for_open(|| Ok(opening.Status()?.0 == 0), || opening.Cancel(), active, deadline)? {
        return Ok(());
    }
    let file = opening.GetResults()?;
    let reading = file.OpenReadAsync()?;
    if !wait_for_open(|| Ok(reading.Status()?.0 == 0), || reading.Cancel(), active, deadline)? {
        return Ok(());
    }
    let stream = reading.GetResults()?;
    verify_stream(&stream, selected)?;
    let mime = stream.ContentType()?;
    let source = MediaSource::CreateFromStream(&stream, &mime)?;
    let player = MediaPlayer::new()?;
    let play = || -> windows::core::Result<()> {
        let item = MediaPlaybackItem::Create(&source)?;
        let opening_media = source.OpenAsync()?;
        if !wait_for_open(|| Ok(opening_media.Status()?.0 == 0), || opening_media.Cancel(), active, deadline)? {
            return Ok(());
        }
        opening_media.GetResults()?;
        if item.AudioTracks()?.Size()? == 0 {
            return Err(Error::new(E_FAIL, "This media file has no audio track"));
        }
        let (finished, events) = mpsc::channel();
        let failed = finished.clone();
        // Closing the player releases its handlers even when opening or playback fails.
        player.MediaEnded(&TypedEventHandler::new(move |_, _| {
            let _ = finished.send(Ok(()));
            Ok(())
        }))?;
        player.MediaFailed(&TypedEventHandler::<MediaPlayer, MediaPlayerFailedEventArgs>::new(move |_, args| {
            let error = match args.as_ref() {
                Some(info) => {
                    Error::new(info.ExtendedErrorCode().unwrap_or(E_FAIL), info.ErrorMessage().unwrap_or_default().to_string_lossy())
                }
                None => Error::new(E_FAIL, "Windows could not play the sound"),
            };
            let _ = failed.send(Err(error));
            Ok(())
        }))?;
        // Notifications do not take over the user's system media keys.
        player.CommandManager()?.SetIsEnabled(false)?;
        player.SetSource(&item)?;
        if !active() {
            return Ok(());
        }
        player.Play()?;
        while active() {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(timeout());
            }
            match events.recv_timeout(left.min(Duration::from_millis(100))) {
                Ok(result) => return result,
                Err(mpsc::RecvTimeoutError::Timeout) => (),
                Err(mpsc::RecvTimeoutError::Disconnected) => return Err(Error::new(E_FAIL, "Windows closed the audio player")),
            }
        }
        Ok(())
    };
    let result = play();
    let close_player = player.Close();
    let close_source = source.Close();
    let close_stream = stream.Close();
    result.and(close_player).and(close_source).and(close_stream)
}

// Keep WinRT operations and their results on the audio worker's apartment. A zero WinRT AsyncStatus is Started.
fn wait_for_open(
    pending: impl Fn() -> windows::core::Result<bool>, cancel: impl Fn() -> windows::core::Result<()>, active: &dyn Fn() -> bool,
    deadline: Instant,
) -> windows::core::Result<bool> {
    while pending()? {
        if !active() {
            let _ = cancel();
            return Ok(false);
        }
        if Instant::now() >= deadline {
            let _ = cancel();
            return Err(timeout());
        }
        thread::sleep(Duration::from_millis(10));
    }
    Ok(active())
}

fn verify_stream(stream: &IRandomAccessStreamWithContentType, selected: &File) -> windows::core::Result<()> {
    let provider: IUnbufferedFileHandleProvider = stream.cast()?;
    // SAFETY: the provider owns the handle and stays alive and idle until its paired Close call below.
    let handle = unsafe { provider.OpenUnbufferedFileHandle(None) }?;
    let verified = check_sound_handle(selected, HANDLE(handle as _)).map_err(|e| Error::new(E_FAIL, e.to_string()));
    // SAFETY: this closes the exact stream handle opened above, before the decoder starts reading.
    let closed = unsafe { provider.CloseUnbufferedFileHandle() };
    verified.and(closed)
}

fn timeout() -> Error {
    Error::new(ERROR_TIMEOUT.to_hresult(), format!("Playback reached its {}-second limit", ACTION_LIMIT.as_secs()))
}
