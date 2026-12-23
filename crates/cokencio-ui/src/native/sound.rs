use cokencio_domain::Tone;
use rodio::{source::SineWave, Decoder, OutputStreamBuilder, Sink, Source};
use std::{
    io::Cursor,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{self, RecvTimeoutError, SyncSender},
        Arc,
    },
    time::{Duration, Instant},
};

pub struct Sound {
    pub tone: Tone,
    pub variant: u8,
    pub volume: u8,
    pub preview: bool,
    pub speech: Option<Speech>,
}

pub struct Speech {
    pub text: String,
    pub piper: Option<Piper>,
}

pub struct Piper {
    executable: PathBuf,
    model: PathBuf,
}

impl Piper {
    pub fn configured(config: &cokencio_storage::Config, profile: &Path) -> Option<Self> {
        let voices = profile.join("voices");
        let local_model = voices.join("es_MX-claude-high.onnx");
        let model = config
            .piper_model
            .clone()
            .or_else(|| local_model.is_file().then_some(local_model))?;
        let local_executable = voices.join(if cfg!(target_os = "windows") {
            "piper-env/Scripts/piper.exe"
        } else {
            "piper-env/bin/piper"
        });
        let executable = config
            .piper_executable
            .clone()
            .or_else(|| local_executable.is_file().then_some(local_executable))
            .unwrap_or_else(|| PathBuf::from("piper"));
        Some(Self { executable, model })
    }

    fn synthesize(&self, text: &str) -> Result<Decoder<Cursor<Vec<u8>>>, String> {
        let audio = tempfile::tempdir().map_err(|error| error.to_string())?;
        let wave = audio.path().join("alert.wav");
        let mut command = std::process::Command::new(&self.executable);
        #[cfg(target_os = "windows")]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x0800_0000);
        }
        command.arg("-m").arg(&self.model).arg("-f").arg(&wave);
        run_reader(command, text, Duration::from_secs(15))
            .map_err(|error| format!("Piper: {error}"))?;
        let samples = std::fs::read(wave).map_err(|error| format!("Audio de Piper: {error}"))?;
        Decoder::try_from(Cursor::new(samples)).map_err(|error| format!("Audio de Piper: {error}"))
    }
}

pub const SPEECH_SUPPORTED: bool = cfg!(any(target_os = "linux", target_os = "windows"));

#[cfg(target_os = "linux")]
fn speech_command(volume: u8) -> std::process::Command {
    let mut command = std::process::Command::new("espeak-ng");
    command.args(["-v", "es-419", "-a", &volume.to_string(), "--stdin"]);
    command
}

#[cfg(target_os = "windows")]
fn speech_command(volume: u8) -> std::process::Command {
    use std::os::windows::process::CommandExt;

    let mut command = std::process::Command::new("powershell.exe");
    command.creation_flags(0x0800_0000);
    command.args(["-NoProfile", "-NonInteractive", "-Command", &format!(r#"
        $ErrorActionPreference = 'Stop'
        [Console]::InputEncoding = [System.Text.Encoding]::UTF8
        Add-Type -AssemblyName System.Speech
        $speaker = New-Object System.Speech.Synthesis.SpeechSynthesizer
        $voices = $speaker.GetInstalledVoices() | Where-Object {{
            $_.Enabled -and $_.VoiceInfo.Culture.TwoLetterISOLanguageName -eq 'es'
        }}
        $voice = $voices | Sort-Object -Property @{{ Expression = {{ $_.VoiceInfo.Culture.Name -ne 'es-MX' }} }} | Select-Object -First 1
        if (-not $voice) {{ throw 'No hay una voz de escritorio en español instalada.' }}
        $speaker.SelectVoice($voice.VoiceInfo.Name)
        $speaker.Volume = {volume}
        $speaker.Speak([Console]::In.ReadToEnd())
    "#)]);
    command
}

#[cfg(any(target_os = "linux", target_os = "windows"))]
fn speak(text: &str, volume: u8) -> Result<(), String> {
    run_reader(speech_command(volume), text, Duration::from_secs(10))
}

fn run_reader(
    mut command: std::process::Command,
    text: &str,
    timeout: Duration,
) -> Result<(), String> {
    use std::{io::Write, process::Stdio};

    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| format!("No se pudo iniciar el lector de voz: {error}"))?;
    let result = child
        .stdin
        .take()
        .ok_or_else(|| std::io::Error::other("Entrada de voz no disponible"))
        .and_then(|mut input| input.write_all(text.as_bytes()));
    if let Err(error) = result {
        let _ = child.kill();
        let _ = child.wait();
        return Err(format!(
            "No se pudo enviar el texto al lector de voz: {error}"
        ));
    }
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => return Ok(()),
            Ok(Some(status)) => {
                let output = child
                    .wait_with_output()
                    .map_err(|error| error.to_string())?;
                let reason = String::from_utf8_lossy(&output.stderr);
                return Err(format!(
                    "Falló el lector de voz ({status}). {}",
                    reason.trim()
                ));
            }
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(25)),
            result => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(match result {
                    Err(error) => format!("Falló el lector de voz: {error}"),
                    _ => format!("El lector de voz superó {} segundos.", timeout.as_secs()),
                });
            }
        }
    }
}

#[cfg(not(any(target_os = "linux", target_os = "windows")))]
fn speak(_: &str, _: u8) -> Result<(), String> {
    Err("La lectura por voz está disponible en Linux y Windows.".into())
}

pub fn start(
    report: impl Fn(Result<(), String>) + Send + Sync + 'static,
) -> std::io::Result<SyncSender<Sound>> {
    let (sender, receiver) = mpsc::sync_channel::<Sound>(4);
    let report = Arc::new(report);
    std::thread::Builder::new()
        .name("cokencio-audio".into())
        .spawn(move || {
            let mut output = None;
            let failed = Arc::new(AtomicBool::new(false));
            loop {
                let sound = match receiver.recv_timeout(Duration::from_secs(3)) {
                    Ok(sound) => sound,
                    Err(RecvTimeoutError::Timeout) => {
                        output = None;
                        continue;
                    }
                    Err(RecvTimeoutError::Disconnected) => break,
                };
                let mut wave = None;
                if let Some(speech) = &sound.speech {
                    if let Some(piper) = &speech.piper {
                        match piper.synthesize(&speech.text) {
                            Ok(source) => wave = Some(source),
                            Err(error) => {
                                report(Err(error));
                                if sound.preview {
                                    continue;
                                }
                            }
                        }
                    } else {
                        output = None;
                        match speak(&speech.text, sound.volume) {
                            Ok(()) => {
                                if sound.preview {
                                    report(Ok(()));
                                }
                                continue;
                            }
                            Err(error) => {
                                report(Err(error));
                                if sound.preview {
                                    continue;
                                }
                            }
                        }
                    }
                }
                if failed.swap(false, Ordering::AcqRel) {
                    output = None;
                }
                let opening = output.is_none();
                if opening {
                    let failure = failed.clone();
                    let report_error = report.clone();
                    match OutputStreamBuilder::from_default_device().and_then(|builder| {
                        builder
                            .with_error_callback(move |error| {
                                failure.store(true, Ordering::Release);
                                report_error(Err(format!("Se perdió la salida de audio: {error}")));
                            })
                            .open_stream()
                    }) {
                        Ok(stream) => output = Some(stream),
                        Err(error) => {
                            report(Err(format!(
                                "Audio no disponible en la salida predeterminada: {error}"
                            )));
                            continue;
                        }
                    }
                }
                if let Some(stream) = &output {
                    let sink = Sink::connect_new(stream.mixer());
                    sink.set_volume(f32::from(sound.volume) / 100.0);
                    // Give an idle output time to resume before playing the audible samples.
                    if opening {
                        sink.append(
                            SineWave::new(440.0)
                                .amplify(0.0)
                                .take_duration(Duration::from_millis(110)),
                        );
                    }
                    let max_playback = if let Some(source) = wave {
                        sink.append(source);
                        Duration::from_secs(15)
                    } else {
                        let base = match sound.tone {
                            Tone::Principal => 659.25,
                            Tone::Auxiliary => 440.0,
                            Tone::Helper => 523.25,
                        } + f32::from(sound.variant) * 110.0;
                        for frequency in [base, base * 1.25] {
                            sink.append(
                                SineWave::new(frequency)
                                    .amplify(0.55)
                                    .take_duration(Duration::from_millis(185)),
                            );
                        }
                        Duration::from_secs(3)
                    };
                    let began = Instant::now();
                    while !sink.empty()
                        && !failed.load(Ordering::Acquire)
                        && began.elapsed() < max_playback
                    {
                        std::thread::sleep(Duration::from_millis(12));
                    }
                    if !failed.load(Ordering::Acquire) {
                        if !sink.empty() {
                            failed.store(true, Ordering::Release);
                            report(Err(
                                "La salida de audio no terminó de reproducir el aviso.".into()
                            ));
                        } else if sound.preview {
                            report(Ok(()));
                        }
                    }
                }
            }
        })?;
    Ok(sender)
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requiere una salida de audio activa"]
    fn preview_completes_on_the_default_output() -> Result<(), Box<dyn std::error::Error>> {
        let (reports, result) = mpsc::channel();
        let sender = start(move |report| {
            let _ = reports.send(report);
        })?;
        sender.send(Sound {
            tone: Tone::Principal,
            variant: 0,
            volume: 8,
            preview: true,
            speech: None,
        })?;
        result.recv_timeout(Duration::from_secs(6))??;
        Ok(())
    }
}
