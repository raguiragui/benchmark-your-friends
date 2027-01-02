use crate::analysis::{run_analysis, Frame, IncrementalAnalyzer, Opts};
use crate::steamvr;
use crate::parse::{parse_log_line, Event};
use crate::{Cli, Cmd};
use std::path::PathBuf;

fn check(failures: &mut Vec<String>, name: &str, cond: bool, extra: &str) {
    println!("  [{}] {name}{}", if cond { "ok" } else { "FAIL" },
             if extra.is_empty() { String::new() } else { format!("  ({extra})") });
    if !cond { failures.push(name.into()); }
}

fn mod_ev(epoch: f64, name: &str, uid: &str, state: &str) -> Event {
    let mut e = Event::new("moderation", epoch);
    e.name = Some(name.into()); e.user_id = Some(uid.into());
    e.state = Some(state.into()); e
}
fn join_ev(epoch: f64, name: &str, uid: &str, kind: &str) -> Event {
    let mut e = Event::new(kind, epoch);
    e.name = Some(name.into()); e.user_id = Some(uid.into()); e
}

pub fn cmd_selftest(cli: Cli) -> i32 {
    let (tmpdir, keep) = match &cli.cmd {
        Some(Cmd::Selftest { tmpdir, keep }) => (tmpdir.clone(), *keep),
        _ => (None, false),
    };
    let tmp = tmpdir.unwrap_or_else(|| {
        std::env::temp_dir().join(format!("byf_selftest_{}", std::process::id()))
    });
    let _ = std::fs::create_dir_all(&tmp);
    println!("selftest dir: {}", tmp.display());
    let mut failures: Vec<String> = Vec::new();

    // [1] log line parser
    println!("\n[1] log line parser");
    let samples: &[(&str, &str)] = &[
        ("2024.01.01 10:00:00 Debug      -  [ModerationManager] Alice avatar is hidden", "moderation"),
        ("2024.01.01 10:00:00 Debug      -  [ModerationManager] Alice avatar is enabled", "moderation"),
        ("2024.01.01 10:00:00 Debug      -  [Behaviour] OnPlayerJoined Carol (usr_00000000-0000-4000-8000-000000000000)", "joined"),
        ("2024.01.01 10:00:00 Debug      -  [Behaviour] OnPlayerLeft Carol (usr_00000000-0000-4000-8000-000000000000)", "left"),
        ("2024.01.01 10:00:00 Debug      -  [AssetBundleDownloadManager] [103] Unpacking Avatar (TestAvatar by Carol)", "asset_unpack"),
        ("2024.01.01 10:00:00 Debug      -  [AssetBundleDownloadManager] Starting download of Avatar @ 16 MB, 0 still queued.", "asset_download"),
        ("2024.01.01 20:00:00 Debug - [Behaviour] Switching Dana to avatar Test Dress", "switch"),
    ];
    for (line, want) in samples {
        let got = parse_log_line(line, 0, 0.0).map(|e| e.kind).unwrap_or_default();
        check(&mut failures, &format!("parse -> {want}"), &got == *want, &format!("got {got}"));
    }
    check(&mut failures, "moderation state=hide",
          parse_log_line(samples[0].0, 0, 0.0).and_then(|e| e.state) == Some("hide".into()), "");
    check(&mut failures, "OnPlayerLeftRoom is not a player",
          parse_log_line("2024.01.01 11:00:00 Debug      -  [Behaviour] OnPlayerLeftRoom", 0, 0.0).is_none(), "");
    check(&mut failures, "moderation 'enabled' -> show",
          parse_log_line(samples[1].0, 0, 0.0).and_then(|e| e.state) == Some("show".into()), "");

    // [2] synthetic session
    println!("\n[2] synthetic session");
    let e0 = 1_700_000_000.0f64; // 2024-01-01 10:00:00 UTC (approx; only relative)
    let a = "usr_a1111111-1111-4111-8111-111111111111";
    let b = "usr_b2222222-2222-4222-8222-222222222222";
    let mut events: Vec<Event> = vec![
        join_ev(e0 + 1.0, "Alice", a, "joined"),
        join_ev(e0 + 1.0, "Bob", b, "joined"),
    ];
    let sh_t = [0.0, 14.0, 27.0, 41.0, 54.0, 68.0, 81.0];
    let cu_t = [88.0, 102.0, 115.0, 129.0, 142.0, 156.0];
    for (i, &t) in sh_t.iter().enumerate() {
        events.push(mod_ev(e0 + t, "Alice", a, if i % 2 == 0 { "hide" } else { "show" }));
    }
    for (i, &t) in cu_t.iter().enumerate() {
        events.push(mod_ev(e0 + t, "Bob", b, if i % 2 == 0 { "hide" } else { "show" }));
    }
    let sh_show: [(f64, f64); 3] = [(14.0, 27.0), (41.0, 54.0), (68.0, 81.0)];
    let cu_show: [(f64, f64); 3] = [(102.0, 115.0), (129.0, 142.0), (156.0, 175.0)];
    // deterministic pseudo-noise
    let mut seed: u64 = 42;
    let mut rnd = move || -> f64 {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        ((seed >> 33) % 2000) as f64 / 1000.0 - 1.0 // [-1, 1)
    };
    let mut frames: Vec<Frame> = Vec::new();
    let mut t = e0 - 5.0;
    while t <= e0 + 170.0 {
        let rel = t - e0;
        let mut f_ms = 16.667 + 0.25 * rnd();
        let mut gpu = 8.0 + 0.3 * rnd();
        let mut cpu = 4.0 + 0.2 * rnd();
        let mut interval = 1000.0 / 60.0;
        for &(lo, hi) in &sh_show { if lo <= rel && rel < hi { f_ms += 3.0; gpu += 2.5; cpu += 0.5; } }
        for &(lo, hi) in &cu_show { if lo <= rel && rel < hi { f_ms += 1.2; gpu += 1.0; } }
        if (80.0..81.0).contains(&rel) { f_ms = 1.0; gpu = 0.8; cpu = 0.5; interval = 0.0; }
        frames.push(Frame { epoch: t, frame_ms: Some(f_ms), interval_ms: Some(f_ms),
            app_gpu_ms: Some(gpu), app_render_ms: Some(cpu), ..Default::default() });
        t += 1.0 / 60.0;
    }
    check(&mut failures, "frames generated", frames.len() > 5000, &format!("n={}", frames.len()));
    let rep = run_analysis(frames.clone(), events.clone(), &Opts::default());
    // camera toggle inside a pair window disqualifies that pair
    let mut ev_cam = events.clone();
    let mut cam = Event::new("camera", e0 + 20.0);
    cam.detail = Some("[VRC_Camera]Toggle: Flying".into());
    ev_cam.push(cam);
    let rep_cam = run_analysis(frames.clone(), ev_cam, &Opts::default());
    let n_ok = rep.results.iter().flat_map(|(_, ps)| ps.iter()).filter(|pc| pc.skip.is_none()).count();
    let n_cam = rep_cam.results.iter().flat_map(|(_, ps)| ps.iter()).filter(|pc| pc.skip.is_none()).count();
    check(&mut failures, "camera toggle disqualifies pair", n_cam < n_ok, &format!("{n_ok} -> {n_cam}"));
    // 60 ms spike frames already in synthetic set disqualify some pairs
    let sh_row = rep.rows.first();
    check(&mut failures, "no negative row deltas", rep.rows.iter().all(|r| ["frame", "gpu", "cpu"].iter().all(|m| r.delta(m) >= 0.0)),
          &format!("rows={:?}", rep.rows.iter().map(|r| (r.avatar.clone(), r.delta("frame"), r.delta("gpu"), r.delta("cpu"))).collect::<Vec<_>>()));
    // depress GPU in first Alice show window -> that toggle reading is DQ'd
    let mut frames_neg = frames.clone();
    for f in frames_neg.iter_mut() {
        if (e0 + 14.0..e0 + 27.0).contains(&f.epoch) { if let Some(v) = &mut f.app_gpu_ms { *v -= 5.0; } }
    }
    let rep_neg = run_analysis(frames_neg, events.clone(), &Opts::default());
    let n_neg_dq = rep_neg.results.iter().flat_map(|(_, ps)| ps.iter()).filter(|pc| pc.skip.as_deref().map_or(false, |r| r.contains("negative delta"))).count();
    check(&mut failures, "negative GPU delta disqualifies pair", n_neg_dq > 0, &format!("neg_dq={n_neg_dq}"));
    check(&mut failures, "sample sizes recorded", sh_row.map_or(false, |r| r.n_samples > 0 && r.n_considered >= r.n_pairs),
          &format!("samples={} dq={}/{}", sh_row.map_or(0, |r| r.n_samples), sh_row.map_or(0, |r| r.n_dq), sh_row.map_or(0, |r| r.n_considered)));
    // Leaving alone (no moderation) gives a show->hide delta sample:
    // avatar present 10005..10030 (+3/+2.5/+0.5), leaves at 10030.
    let lb = 10000.0;
    let mut lf: Vec<Frame> = Vec::new();
    let mut t = lb;
    while t <= lb + 50.0 {
        let mut f_ms = 16.667; let mut gpu = 8.0; let mut cpu = 4.0;
        if (lb + 5.0..lb + 30.0).contains(&t) { f_ms += 3.0; gpu += 2.5; cpu += 0.5; }
        lf.push(Frame { epoch: t, frame_ms: Some(f_ms), interval_ms: Some(f_ms),
            app_gpu_ms: Some(gpu), app_render_ms: Some(cpu), ..Default::default() });
        t += 1.0/60.0;
    }
    let le = vec![join_ev(lb + 1.0, "Leaver", "usr_leaver1", "joined"),
                  join_ev(lb + 30.0, "Leaver", "usr_leaver1", "left")];
    let rep_leave = run_analysis(lf, le, &Opts::default());
    let lr = rep_leave.rows.first();
    check(&mut failures, "leave-only sample yields row", lr.is_some() && lr.map_or(false, |r| r.n_pairs >= 1),
          &format!("rows={:?}", rep_leave.rows.iter().map(|r| (r.avatar.clone(), r.n_pairs, r.delta("gpu"))).collect::<Vec<_>>()));
    if let Some(r) = lr {
        check(&mut failures, "leave delta positive", r.delta("gpu") > 1.0 && r.delta("frame") > 1.0,
              &format!("gpu={:.2} frame={:.2}", r.delta("gpu"), r.delta("frame")));
    }
    // Join (cheap avatar +2/+2.5) and switch to expensive (+5/+4) samples.
    let jb = 20000.0;
    let mut jf: Vec<Frame> = Vec::new();
    let mut t = jb;
    while t <= jb + 80.0 {
        let mut f_ms = 16.667; let mut gpu = 8.0; let mut cpu = 4.0;
        if (jb + 30.0..jb + 50.0).contains(&t) { f_ms += 2.0; gpu += 2.5; cpu += 0.5; }
        if t >= jb + 50.0 { f_ms += 5.0; gpu += 4.0; cpu += 1.0; }
        jf.push(Frame { epoch: t, frame_ms: Some(f_ms), interval_ms: Some(f_ms),
            app_gpu_ms: Some(gpu), app_render_ms: Some(cpu), ..Default::default() });
        t += 1.0/60.0;
    }
    let mut sw1 = Event::new("switch", jb + 31.0); sw1.name = Some("Joiner".into());
    sw1.user_id = Some("usr_joiner1".into()); sw1.avatar = Some("Cheap".into());
    let mut sw2 = Event::new("switch", jb + 50.0); sw2.name = Some("Joiner".into());
    sw2.user_id = Some("usr_joiner1".into()); sw2.avatar = Some("Expensive".into());
    // Switch at 50 only counts because hide (49.5) -> show (50) flips.
    let rep_join = run_analysis(jf, vec![join_ev(jb + 30.0, "Joiner", "usr_joiner1", "joined"), sw1, sw2,
        mod_ev(jb + 49.5, "Joiner", "usr_joiner1", "hide"), mod_ev(jb + 50.0, "Joiner", "usr_joiner1", "show")], &Opts::default());
    let by_avatar = |name: &str| rep_join.rows.iter().find(|r| r.avatar == name);
    check(&mut failures, "join sample yields row", by_avatar("Cheap").map_or(false, |r| r.n_pairs >= 1 && r.delta("gpu") > 2.0),
          &format!("rows={:?}", rep_join.rows.iter().map(|r| (r.avatar.clone(), r.n_pairs, r.delta("gpu"), r.n_h2s)).collect::<Vec<_>>()));
    check(&mut failures, "switch sample yields row", by_avatar("Expensive").map_or(false, |r| r.n_pairs >= 1 && r.n_h2s == 1 && r.delta("gpu") > 1.0),
          &format!("rows={:?}", rep_join.rows.iter().map(|r| (r.avatar.clone(), r.n_pairs, r.delta("gpu"), r.n_switch)).collect::<Vec<_>>()));
    let row_for = |uid: &str| rep.rows.iter().find(|r| r.user_ids.contains(uid)).cloned();
    let sh = row_for(a);
    check(&mut failures, "Alice row present", sh.is_some(), "");
    if let Some(r) = &sh {
        check(&mut failures, "Alice >=3 pairs", r.n_pairs >= 3, &format!("n_pairs={}", r.n_pairs));
        check(&mut failures, "Alice frame delta >1.5ms", r.delta("frame") > 1.5, &format!("delta={:.2}", r.delta("frame")));
        check(&mut failures, "Alice gpu delta >1.5ms", r.delta("gpu") > 1.5, &format!("delta={:.2}", r.delta("gpu")));
        check(&mut failures, "Alice tier not VERY LOW", r.tier != "VERY LOW", &format!("tier={}", r.tier));
        check(&mut failures, "Alice confidence >0", r.confidence > 0, &format!("conf={}", r.confidence));
        check(&mut failures, "Alice world SNR present", r.world_snr.contains_key("gpu") && r.world_snr["gpu"] > 0.0,
              &format!("world_snr={:?}", r.world_snr));
    }
    if let Some(cu) = row_for(b) {
        check(&mut failures, "Bob gpu delta < Alice", cu.delta("gpu") < sh.as_ref().map(|r| r.delta("gpu")).unwrap_or(99.0),
              &format!("cu={:.2}", cu.delta("gpu")));
    } else {
        check(&mut failures, "Bob row present", false, "");
    }

    // [3] incremental analyzer + cache round-trip
    println!("\n[3] incremental analyzer");
    let mut inc = IncrementalAnalyzer::new(vec!["frame".into(), "gpu".into(), "cpu".into()]);
    let r1 = inc.feed(&frames, &events, Some(&tmp));
    check(&mut failures, "incremental feed returns rep", r1.is_some(), "");
    let n1 = r1.map(|r| r.rows.len()).unwrap_or(0);
    let r2 = inc.feed(&frames, &events, Some(&tmp));
    check(&mut failures, "refeed same data: rows stable", r2.map(|r| r.rows.len()).unwrap_or(0) == n1, "");
    // feed truncated at boundary+2s (show window incomplete), then extended:
    // the pair must be picked up on the second feed even though user_wm
    // already passed the show event.
    let cut: Vec<crate::analysis::Frame> = frames.iter().filter(|f| f.epoch <= e0 + 14.2).cloned().collect();
    let mut inc3 = IncrementalAnalyzer::new(vec!["frame".into(), "gpu".into(), "cpu".into()]);
    let _ = inc3.feed(&cut, &events, Some(&tmp));
    let real = |inc: &IncrementalAnalyzer| inc.pool.values().filter(|(_, pc)| !pc.stats.is_empty()).count();
    let n_before = real(&inc3);
    let _ = inc3.feed(&frames, &events, Some(&tmp));
    check(&mut failures, "incomplete pair picked up on extended feed",
          real(&inc3) > n_before, &format!("real pairs {n_before} -> {}", real(&inc3)));

    let cache: PathBuf = tmp.join("analysis_cache.json");
    inc.save(&cache);
    let mut inc2 = IncrementalAnalyzer::new(vec!["frame".into(), "gpu".into(), "cpu".into()]);
    check(&mut failures, "cache load", inc2.load(&cache), "");
    check(&mut failures, "cache pool non-empty", !inc2.pool.is_empty(), &format!("pool={}", inc2.pool.len()));
    check(&mut failures, "no usr_ ids in row names", rep.rows.iter().all(|r| !r.worn_by.starts_with("usr_") && !r.avatar.contains("usr_")),
          &format!("worn_by={:?}", rep.rows.iter().map(|r| r.worn_by.clone()).collect::<Vec<_>>()));
    let cached_rows = inc2.rep.as_ref().map_or(false, |r| r.rows.iter().all(|x| !x.worn_by.starts_with("usr_")));
    check(&mut failures, "no usr_ ids after cache reload", cached_rows, "");

    // [4] install / uninstall cycle against a fake Steam dir
    println!("\n[4] install / uninstall");
    let fake_steam = tmp.join("fake_steam");
    let fake_install = tmp.join("installed");
    let lines = steamvr::install_all(Some(&fake_steam), true, Some(&fake_install));
    check(&mut failures, "install produced lines", !lines.is_empty(), &lines.join("; "));
    check(&mut failures, "install wrote vrmanifest", fake_install.join("benchmark_your_friends.vrmanifest").exists(), "");
    check(&mut failures, "install registered appconfig",
          fake_steam.join("config/appconfig.json").exists(), "");
    check(&mut failures, "install wrote vrappconfig",
          fake_steam.join("config/vrappconfig/benchmark_your_friends.vrappconfig").exists(), "");
    let vrc_txt = std::fs::read_to_string(fake_steam.join("config/vrappconfig/benchmark_your_friends.vrappconfig")).unwrap_or_default();
    check(&mut failures, "autolaunch on", vrc_txt.contains("\"autolaunch\": true"), "");
    let lines = steamvr::uninstall_all_ex(Some(&fake_steam), &fake_install);
    check(&mut failures, "uninstall logged", lines.len() >= 2, &lines.join("; "));
    check(&mut failures, "uninstall removed vrmanifest", !fake_install.join("benchmark_your_friends.vrmanifest").exists(), "");
    check(&mut failures, "uninstall removed vrappconfig", !fake_steam.join("config/vrappconfig/benchmark_your_friends.vrappconfig").exists(), "");

    // hitch detection: baseline 11 ms, one 40 ms spike 2 s after a show
    {
        let mut frames: Vec<crate::analysis::Frame> = Vec::new();
        for i in 0..1200 {
            let epoch = 1000.0 + i as f64 * 0.011;
            let iv = if i == 900 { 50.0 } else { 11.0 };
            frames.push(crate::analysis::Frame { epoch, interval_ms: Some(iv), app_gpu_ms: Some(5.0), app_render_ms: Some(6.0), ..Default::default() });
        }
        let mut ev = crate::parse::Event::new("moderation", 1000.0 + 809.0 * 0.011); // ~1 s before the spike
        ev.name = Some("Alice".into()); ev.state = Some("show".into());
        let hs = crate::analysis::detect_hitches(&frames, &[ev]);
        check(&mut failures, "one hitch detected", hs.len() == 1, &format!("got {}", hs.len()));
        check(&mut failures, "hitch attributed to show", hs.first().map(|h| h.cause_name.as_deref()) == Some(Some("Alice")), "");
    }

    // self-join filter: Phossu joins on every world Enter, so their
    // joins should not attribute hitches (a second user does).
    {
        let mut frames: Vec<crate::analysis::Frame> = Vec::new();
        for i in 0..1200 {
            let epoch = 1000.0 + i as f64 * 0.011;
            let iv = if i == 900 || i == 940 { 50.0 } else { 11.0 };
            frames.push(crate::analysis::Frame { epoch, interval_ms: Some(iv), app_gpu_ms: Some(5.0), app_render_ms: Some(6.0), ..Default::default() });
        }
        let mut evs = Vec::new();
        for &t in &[100.0f64, 200.0, 300.0] {
            let mut w = crate::parse::Event::new("world", 1000.0 + t); w.detail = Some("Enter".into()); evs.push(w);
            let mut j = crate::parse::Event::new("joined", 1000.0 + t); j.name = Some("Phossu".into()); evs.push(j);
        }
        let mut j2 = crate::parse::Event::new("joined", 1000.0 + 940.0 * 0.011 - 1.0); j2.name = Some("Alice".into()); evs.push(j2);
        let hs = crate::analysis::detect_hitches(&frames, &evs);
        check(&mut failures, "self join not attributed", hs.iter().all(|h| h.cause_name.as_deref() != Some("Phossu")), &format!("{:?}", hs.iter().map(|h| h.cause_name.clone()).collect::<Vec<_>>()));
        check(&mut failures, "other join attributed", hs.iter().any(|h| h.cause_name.as_deref() == Some("Alice")), "");
    }

    if !keep { let _ = std::fs::remove_dir_all(&tmp); }
    if failures.is_empty() { println!("\nSELFTEST: ALL PASS"); 0 } else {
        println!("\nSELFTEST: {} FAILURE(S): {:?}", failures.len(), failures); 1
    }
}
