//! Native game control flow for the Japanese edition. The x86 game thread
//! retains ownership of the legacy objects, callbacks and graphics context.
//! Only fixed operations and their scalar results cross the process boundary.

macro_rules! operations {
    ($($name:ident),+ $(,)?) => {
        #[repr(u8)]
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub enum Op { $($name),+ }

        impl Op {
            #[cfg(target_arch = "x86")]
            pub fn decode(byte: u8) -> Option<Self> {
                [$(Self::$name),+].get(usize::from(byte)).copied()
            }
        }
    }
}

operations!(
    Initialize,
    Interactive,
    Shutdown,
    Done,
    Begin,
    Intro,
    Menu,
    Custom,
    LoadCustom,
    LoadLevel,
    LevelError,
    Movie,
    StartMusic,
    FadeIn,
    Playing,
    FadeOut,
    FastFade,
    Faded,
    NextLevel,
    Back,
    Resolve,
    Retry,
    ExitLevel,
    CheckEnd,
    Ending,
    Leave,
    BeginFrame,
    Delta,
    Target,
    StartTick,
    Tick,
    TimerDelay,
    FireTimer,
    SaveTimer,
    CancelTimer,
    FinishTick,
    SetClock,
    Blend,
    RestoreDelta,
    Events,
    Simulate,
    Render,
    Delay,
    Present,
);

pub const READY: &[u8] = b"PMRE64\x03";

#[cfg(any(test, target_arch = "x86_64"))]
mod game {
    use super::Op::{self, *};
    use std::io;

    type Call<'a> = dyn FnMut(Op, u32) -> io::Result<u32> + 'a;

    // 0x4756fa. Look up the next occupied slot only after the previous
    // callback returns. It can add or remove timers later in this same tick.
    fn timers(call: &mut Call<'_>, mut slot: u32) -> io::Result<()> {
        while slot < 64 {
            let remaining = call(TimerDelay, 0)?.wrapping_sub(1);
            let delay = if remaining.cast_signed() <= 0 {
                call(FireTimer, remaining)?
            } else {
                remaining
            };
            let op = if delay.cast_signed() < 0 {
                CancelTimer
            } else {
                SaveTimer
            };
            slot = call(op, delay)?;
        }
        Ok(())
    }

    // The authored simulation step stays fixed even at 60 Hz. The original
    // stores time to f32 between ticks and blends the two latest poses.
    fn advance(call: &mut Call<'_>) -> io::Result<()> {
        const STEP: f32 = 1.0 / 32.0;
        let delta = f32::from_bits(call(Delta, 0)?).min(0.1);
        let target = f32::from_bits(call(Target, 0)?) + delta;
        let mut clock = f32::from_bits(call(StartTick, target.to_bits())?);
        while clock < target {
            let input_time = (clock + STEP).min(target);
            let first = call(Tick, input_time.to_bits())?;
            timers(call, first)?;
            let after_callbacks = f32::from_bits(call(FinishTick, 0)?);
            clock = after_callbacks + STEP;
            if clock == after_callbacks {
                return Err(io::Error::other("simulation clock cannot advance"));
            }
            call(SetClock, clock.to_bits())?;
        }
        let alpha = (target - clock + STEP) / STEP;
        call(Blend, alpha.to_bits())?;
        call(RestoreDelta, delta.to_bits())?;
        Ok(())
    }

    // Frame driver at 0x43ea72. State can change inside a callback, so the
    // tests before advancing time and dispatching event 13 are separate.
    fn frame(call: &mut Call<'_>) -> io::Result<()> {
        if call(BeginFrame, 0)? == 0 {
            advance(call)?;
        }
        if call(Events, 0)? == 0 {
            call(Simulate, 0)?;
        }
        if call(Render, 0)? != 0 {
            call(Delay, 0)?;
        }
        call(Present, 0)?;
        Ok(())
    }

    fn fade(call: &mut Call<'_>, op: Op) -> io::Result<()> {
        call(op, 0)?;
        while call(Faded, 0)? != 1 {
            frame(call)?;
        }
        Ok(())
    }

    // Campaign transitions at 0x43ebaa. A loaded save enters the frame
    // loop directly. A retry skips the movie once.
    fn campaign(call: &mut Call<'_>) -> io::Result<()> {
        let movies = call(Begin, 0)? == 1;
        if movies {
            call(Intro, 0)?;
        }
        let mut play_movie = true;
        loop {
            let mut mode = call(Menu, 0)?;
            if mode == 2 {
                call(Leave, 0)?;
                return Ok(());
            }
            loop {
                if mode == 0 {
                    if call(Custom, 0)? == 1 {
                        call(LoadCustom, 0)?;
                    } else if call(LoadLevel, 0)? == 0 {
                        call(LevelError, 0)?;
                        return Ok(());
                    }
                    if movies && play_movie {
                        call(Movie, 0)?;
                    }
                    play_movie = true;
                    call(StartMusic, 0)?;
                }
                call(FadeIn, 0)?;
                let mut state = call(Playing, 0)?;
                while state == 2 {
                    frame(call)?;
                    state = call(Playing, 0)?;
                }
                match state {
                    3 => {
                        fade(call, FadeOut)?;
                        call(NextLevel, 0)?;
                        mode = 0;
                    }
                    1 => {
                        call(Back, 0)?;
                        break;
                    }
                    _ => {
                        let action = call(Resolve, 0)?;
                        fade(call, FastFade)?;
                        match action {
                            0 => mode = 1,
                            1 => {
                                call(Retry, 0)?;
                                play_movie = false;
                                mode = 0;
                            }
                            2 => {
                                call(ExitLevel, 0)?;
                            }
                            _ => {}
                        }
                    }
                }
                match call(CheckEnd, 0)? {
                    1 => break,
                    2 => {
                        call(Ending, 0)?;
                        break;
                    }
                    _ => {}
                }
            }
        }
    }

    pub fn drive(call: &mut Call<'_>) -> io::Result<()> {
        if call(Initialize, 0)? != 0 && call(Interactive, 0)? == 1 {
            campaign(call)?;
        }
        call(Shutdown, 0)?;
        call(Done, 0)?;
        Ok(())
    }

    #[test]
    fn timers_count_down_reschedule_and_cancel() {
        let mut expected = [
            (TimerDelay, 0, 3),
            (SaveTimer, 2, 8),
            (TimerDelay, 0, 1),
            (FireTimer, 0, 0),
            (SaveTimer, 0, 63),
            (TimerDelay, 0, 0),
            (FireTimer, u32::MAX, u32::MAX),
            (CancelTimer, u32::MAX, 64),
        ]
        .into_iter();
        timers(
            &mut |op, arg| {
                let (want, value, reply) = expected.next().unwrap();
                assert_eq!((op, arg), (want, value));
                Ok(reply)
            },
            0,
        )
        .unwrap();
        assert!(expected.next().is_none());
    }

    #[test]
    fn fixed_step_catches_up_and_interpolates() {
        let mut clock = 0.0f32;
        let mut stamps = Vec::new();
        let mut blend = 0.0;
        let mut restored = 0.0;
        advance(&mut |op, bits| {
            let value = f32::from_bits(bits);
            match op {
                Delta => return Ok(0.5f32.to_bits()),
                Target => return Ok(0),
                StartTick => assert_eq!(value, 0.1),
                Tick => {
                    stamps.push(value);
                    return Ok(64);
                }
                FinishTick => {}
                SetClock => clock = value,
                Blend => blend = value,
                RestoreDelta => restored = value,
                _ => panic!("unexpected operation {op:?}"),
            }
            Ok(clock.to_bits())
        })
        .unwrap();
        assert_eq!(stamps, [0.03125, 0.0625, 0.09375, 0.1]);
        assert_eq!(clock, 0.125);
        assert_eq!(restored, 0.1);
        assert!((blend - 0.2).abs() < 1e-6);
    }

    #[test]
    fn retry_skips_one_movie_and_finishes_campaign() {
        let mut states = [4, 3].into_iter();
        let mut menus = [0, 2].into_iter();
        let mut calls = Vec::new();
        drive(&mut |op, _| {
            calls.push(op);
            Ok(match op {
                Initialize | Interactive | Begin | LoadLevel | Resolve | Faded => 1,
                Menu => menus.next().unwrap(),
                Playing => states.next().unwrap(),
                CheckEnd if states.len() == 0 => 2,
                _ => 0,
            })
        })
        .unwrap();
        assert!(calls.contains(&Retry));
        assert_eq!(calls.iter().filter(|&&op| op == Movie).count(), 1);
        assert_eq!(calls.iter().filter(|&&op| op == LoadLevel).count(), 2);
        assert!(calls.ends_with(&[NextLevel, CheckEnd, Ending, Menu, Leave, Shutdown, Done]));
    }

    #[test]
    fn save_to_frame_to_menu() {
        let mut expected = [
            (Initialize, 1),
            (Interactive, 1),
            (Begin, 0),
            (Menu, 1),
            (FadeIn, 0),
            (Playing, 2),
            (BeginFrame, 0),
            (Delta, 0),
            (Target, 0),
            (StartTick, 0),
            (Blend, 0),
            (RestoreDelta, 0),
            (Events, 0),
            (Simulate, 0),
            (Render, 0),
            (Present, 0),
            (Playing, 1),
            (Back, 0),
            (Menu, 2),
            (Leave, 0),
            (Shutdown, 0),
            (Done, 0),
        ]
        .into_iter();
        drive(&mut |op, _| {
            let (next, result) = expected.next().unwrap();
            assert_eq!(op, next);
            Ok(result)
        })
        .unwrap();
        assert!(expected.next().is_none());
    }
}

#[cfg(all(windows, target_arch = "x86_64"))]
pub fn run() -> std::io::Result<()> {
    use std::io::{Read, Write};
    use std::process::{Command, Stdio};
    let app = std::env::current_exe()?;
    // The private directory stays alive until the compatibility host exits.
    // include_bytes borrows the PE's read-only data, even for large builds.
    let runtime = tempfile::Builder::new().prefix("pmre-").tempdir()?;
    let path = runtime.path().join("pmre_host32.exe");
    std::fs::File::create_new(&path)?.write_all(include_bytes!(env!("PMRE_HOST_PATH")))?;
    std::fs::write(
        runtime.path().join("cheats.txt"),
        include_bytes!("../dist/cheats.txt"),
    )?;
    let mut child = Command::new(path)
        .args(std::env::args_os().skip(1))
        .env("PMRE_ENGINE_PIPE", "1")
        .env("PMRE_APP_EXE", app)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let mut requests = child.stdin.take().unwrap();
    let mut replies = child.stdout.take().unwrap();
    let result = (|| {
        let mut magic = [0; READY.len()];
        replies.read_exact(&mut magic)?;
        if magic != READY {
            return Err(std::io::Error::other("incompatible pmre_host32"));
        }
        game::drive(&mut |op, arg| {
            let [a, b, c, d] = arg.to_le_bytes();
            requests.write_all(&[op as u8, a, b, c, d])?;
            let mut data = [0; 4];
            replies.read_exact(&mut data)?;
            Ok(u32::from_le_bytes(data))
        })
    })();
    drop(requests);
    drop(replies);
    let status = child.wait()?;
    drop(runtime);
    if !status.success() {
        std::process::exit(status.code().unwrap_or(1));
    }
    // Closing the GUI or resetting the game closes the pipes at any point.
    match result {
        Err(e)
            if matches!(
                e.kind(),
                std::io::ErrorKind::UnexpectedEof | std::io::ErrorKind::BrokenPipe
            ) =>
        {
            Ok(())
        }
        other => other,
    }
}
