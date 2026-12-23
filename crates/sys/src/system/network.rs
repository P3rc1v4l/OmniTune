//! Round trip time, jitter and loss to two public resolvers. Changes nothing.
use omni_core::{Ctx, Level, Report, Status, Text, t};
use windows::Win32::NetworkManagement::IpHelper::{
    ICMP_ECHO_REPLY, IcmpCloseHandle, IcmpCreateFile, IcmpSendEcho,
};

const TARGETS: [(&str, [u8; 4]); 2] = [("Cloudflare 1.1.1.1", [1, 1, 1, 1]), ("Google 8.8.8.8", [8, 8, 8, 8])];
const ROUNDS: usize = 10;

#[derive(Debug, PartialEq)]
struct Stats {
    average: u32,
    /// Mean difference between consecutive replies.
    jitter: u32,
    lost: usize,
}

/// `None` when nothing came back.
fn stats(times: &[Option<u32>]) -> Option<Stats> {
    let ok: Vec<u32> = times.iter().filter_map(|t| *t).collect();
    let average = ok.iter().sum::<u32>().checked_div(ok.len() as u32)?;
    let steps: u32 = ok.windows(2).map(|w| w[0].abs_diff(w[1])).sum();
    let jitter = steps.checked_div(ok.len().saturating_sub(1) as u32).unwrap_or(0);
    Some(Stats { average, jitter, lost: times.len() - ok.len() })
}

fn ping(address: [u8; 4]) -> Option<u32> {
    let data = [0u8; 32];
    // Room for one reply, the data and an ICMP error message; u64 keeps it aligned.
    let mut reply = [0u64; 32];
    // SAFETY: the handle is closed below; the buffers have the stated sizes.
    unsafe {
        let handle = IcmpCreateFile().ok()?;
        let count = IcmpSendEcho(
            handle,
            u32::from_ne_bytes(address),
            data.as_ptr().cast(),
            data.len() as u16,
            None,
            reply.as_mut_ptr().cast(),
            size_of_val(&reply) as u32,
            1000,
        );
        let _ = IcmpCloseHandle(handle);
        let first = &*reply.as_ptr().cast::<ICMP_ECHO_REPLY>();
        (count > 0 && first.Status == 0).then_some(first.RoundTripTime)
    }
}

pub(super) fn test(ctx: &Ctx) -> Report {
    let mut report = Report::default();
    for (index, (name, address)) in TARGETS.iter().enumerate() {
        let title = Text::raw(*name);
        if ctx.cancelled() {
            report.push(title, Status::Cancelled, t!("abgebrochen", "cancelled"));
            continue;
        }
        ctx.progress(index as f32 / TARGETS.len() as f32, t!("Antwortzeit wird gemessen: {name}", "Measuring response time: {name}"));
        let mut times = Vec::with_capacity(ROUNDS);
        for _ in 0..ROUNDS {
            if ctx.cancelled() {
                break;
            }
            times.push(ping(*address));
            std::thread::sleep(std::time::Duration::from_millis(200));
        }
        match stats(&times) {
            Some(Stats { average, jitter, lost }) => {
                let sent = times.len();
                let message = t!(
                    "{average} ms, Schwankung {jitter} ms, {lost} von {sent} verloren",
                    "{average} ms, jitter {jitter} ms, {lost} of {sent} lost"
                );
                ctx.log(Level::Ok, Text::new(format!("{name}: {}", message.de), format!("{name}: {}", message.en)));
                report.push(title, Status::Done, message);
            }
            None => {
                ctx.log(Level::Warn, t!("{name}: keine Antwort", "{name}: no reply"));
                report.push(title, Status::Failed, t!("keine Antwort", "no reply"));
            }
        }
    }
    report
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Sends pings; CI runners drop them, so only the shape of the report is fixed.
    #[test]
    #[ignore = "uses the network"]
    fn live_one_line_per_target() {
        let report = test(&Ctx::silent());
        for o in &report.outcomes {
            println!("{}: {}", o.title.de, o.message.de);
        }
        assert_eq!(report.outcomes.len(), TARGETS.len());
    }

    #[test]
    fn average_jitter_and_loss() {
        assert_eq!(stats(&[Some(10), Some(14), None, Some(12)]), Some(Stats { average: 12, jitter: 3, lost: 1 }));
        assert_eq!(stats(&[Some(7)]), Some(Stats { average: 7, jitter: 0, lost: 0 }));
        assert_eq!(stats(&[None, None]), None);
    }
}
