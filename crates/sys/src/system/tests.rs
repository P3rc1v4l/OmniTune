use omni_core::Cancel;

use super::*;

#[test]
fn sampling_is_sane() {
    let mut s = Sampler::default();
    let first = s.sample();
    assert_eq!((first.cpu, first.net_down, first.net_up), (0.0, 0, 0));
    std::thread::sleep(Duration::from_millis(200));
    let m = s.sample();
    assert!((0.0..=100.0).contains(&m.cpu));
    assert!(m.mem_total > 0 && m.mem_used <= m.mem_total);
    assert!(m.processes > 10 && m.uptime_secs > 0);
    assert!(m.disks.iter().any(|d| d.name == "C:" && d.total >= d.free));
}

#[test]
fn rate_and_cpu_math() {
    let before = HashMap::from([(1, (100, 100)), (2, (50, 50))]);
    let now = HashMap::from([(1, (300, 150)), (2, (10, 10)), (3, (999, 999))]);
    assert_eq!(rates(&before, &now, Duration::from_secs(2)), (100, 25));
    assert_eq!(rates(&before, &now, Duration::ZERO), (0, 0));
    assert_eq!(cpu_percent(25, 100), 75.0);
    assert_eq!(cpu_percent(0, 0), 0.0);
}

#[test]
fn windows_name() {
    assert_eq!(product_name("Windows 10 Pro", 26100), "Windows 11 Pro");
    assert_eq!(product_name("Windows 10 Pro", 19045), "Windows 10 Pro");
    assert_eq!(health("7").0, Severity::Neutral);
}

/// Read only query of the system drive.
#[test]
fn seek_penalty_query() {
    println!("C: is_ssd = {:?}", is_ssd("C:"));
}

#[test]
fn status_lists_the_basics() {
    let r = status(&Ctx::silent());
    for id in ["windows", "model", "bios", "cpu", "ram", "reboot", "boot"] {
        assert!(r.items.iter().any(|i| i.id == id), "{id}");
    }
    for i in &r.items {
        println!("{:10} {} | {} {:?}", i.id, i.title.de, i.subtitle.de, i.tag.as_ref().map(|t| &t.1.de));
    }
    for n in &r.notes {
        println!("note: {}", n.1.de);
    }
}

#[test]
fn dry_run_and_cancel_change_nothing() {
    let dry = Ctx::new(|_| {}, Cancel::default(), true);
    for task in [Maintenance::RestorePoint, Maintenance::FlushDns, Maintenance::Trim] {
        let r = maintain(&dry, task);
        assert!(r.outcomes.iter().all(|o| matches!(o.status, Status::Planned | Status::Skipped)));
    }
    let cancel = Cancel::default();
    cancel.cancel();
    let ctx = Ctx::new(|_| {}, cancel, false);
    let r = maintain(&ctx, Maintenance::RestorePoint);
    assert_eq!(r.outcomes[0].status, Status::Cancelled);
}
