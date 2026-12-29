//! `cyallo run --gc-trace`: a line for each collection cycle, written as the
//! cycle ends, then one for the whole run.

use std::fs::File;
use std::io::{self, LineWriter, Write};
use std::path::Path;
use std::time::{Duration, Instant};

use cyallo_run::GcEvent;

/// How many bytes are in a mebibyte, which sizes are written in.
const MIB: f64 = (1 << 20) as f64;

/// The pauses of one cycle, or of a whole run.
#[derive(Clone, Copy, Debug, Default)]
struct Pauses {
    count: u64,
    total: Duration,
    longest: Duration,
}

impl Pauses {
    fn add(&mut self, pause: Duration) {
        self.count += 1;
        self.total += pause;
        self.longest = self.longest.max(pause);
    }
}

impl std::fmt::Display for Pauses {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let millis = |time: Duration| time.as_secs_f64() * 1e3;
        write!(
            f,
            "paused {:.3}ms in {} {} (longest {:.3}ms)",
            millis(self.total),
            self.count,
            if self.count == 1 { "pause" } else { "pauses" },
            millis(self.longest),
        )
    }
}

/// What a run's collector has done, written as its events come.
pub struct GcTrace<W> {
    out: W,
    started: Instant,
    /// When the part of the pause being timed began.
    paused_at: Instant,
    /// True once a cycle ended in the pause under way, which was timed then.
    swept: bool,
    /// The pauses since the last cycle ended.
    cycle: Pauses,
    run: Pauses,
    cycles: u64,
    freed: usize,
    /// The first write that failed, reported when the run ends.
    failed: Option<io::Error>,
}

impl GcTrace<LineWriter<File>> {
    /// Traces to the file at `path`, which is made, or emptied.
    pub fn create(path: &Path) -> io::Result<Self> {
        let out = LineWriter::new(File::create(path)?);
        Ok(Self::new(out, Instant::now()))
    }
}

impl<W: Write> GcTrace<W> {
    fn new(out: W, started: Instant) -> Self {
        Self {
            out,
            started,
            paused_at: started,
            swept: false,
            cycle: Pauses::default(),
            run: Pauses::default(),
            cycles: 0,
            freed: 0,
            failed: None,
        }
    }

    /// Takes in `event`, which happened at `now`.
    pub fn see(&mut self, event: GcEvent, now: Instant) {
        match event {
            GcEvent::Pause => {
                self.paused_at = now;
                self.swept = false;
            }
            GcEvent::Swept {
                kept,
                freed,
                reserved,
            } => {
                self.time(now);
                self.swept = true;
                self.cycles += 1;
                self.freed += freed;
                let line = writeln!(
                    self.out,
                    "gc {} at {:.3}ms: {}, {:.2} -> {:.2} MiB, freed {:.2} MiB, heap {:.2} MiB",
                    self.cycles,
                    now.duration_since(self.started).as_secs_f64() * 1e3,
                    self.cycle,
                    mib(kept + freed),
                    mib(kept),
                    mib(freed),
                    mib(reserved),
                );
                self.keep(line);
                self.cycle = Pauses::default();
            }
            GcEvent::Resume => {
                if !self.swept {
                    self.time(now);
                }
            }
        }
    }

    /// Writes the line for the whole run, and gives the first failure to
    /// write, if one did.
    pub fn finish(mut self) -> io::Result<()> {
        let line = writeln!(
            self.out,
            "gc: {} {}, {}, freed {:.2} MiB",
            self.cycles,
            if self.cycles == 1 { "cycle" } else { "cycles" },
            self.run,
            mib(self.freed),
        )
        .and_then(|()| self.out.flush());
        self.keep(line);
        self.failed.map_or(Ok(()), Err)
    }

    /// Counts the pause from where its timing began to `now`.
    fn time(&mut self, now: Instant) {
        let pause = now.duration_since(self.paused_at);
        self.cycle.add(pause);
        self.run.add(pause);
        self.paused_at = now;
    }

    fn keep(&mut self, written: io::Result<()>) {
        if let Err(error) = written {
            self.failed.get_or_insert(error);
        }
    }
}

fn mib(bytes: usize) -> f64 {
    bytes as f64 / MIB
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use cyallo_run::GcEvent;

    use super::GcTrace;

    #[test]
    fn a_cycle_is_written_with_the_pauses_it_took() {
        let start = Instant::now();
        let at = |micros| start + Duration::from_micros(micros);
        let mut out = Vec::new();
        let mut trace = GcTrace::new(&mut out, start);
        // Two slices, the second ending the cycle, then one of the next.
        trace.see(GcEvent::Pause, at(1_000));
        trace.see(GcEvent::Resume, at(1_100));
        trace.see(GcEvent::Pause, at(2_000));
        let swept = GcEvent::Swept {
            kept: 1 << 20,
            freed: 3 << 20,
            reserved: 8 << 20,
        };
        trace.see(swept, at(2_400));
        trace.see(GcEvent::Resume, at(2_401));
        trace.see(GcEvent::Pause, at(3_000));
        trace.see(GcEvent::Resume, at(3_050));
        trace.finish().expect("a `Vec` takes every write");
        assert_eq!(
            String::from_utf8(out).expect("UTF-8"),
            "gc 1 at 2.400ms: paused 0.500ms in 2 pauses (longest 0.400ms), \
             4.00 -> 1.00 MiB, freed 3.00 MiB, heap 8.00 MiB\n\
             gc: 1 cycle, paused 0.550ms in 3 pauses (longest 0.400ms), freed 3.00 MiB\n"
        );
    }
}
