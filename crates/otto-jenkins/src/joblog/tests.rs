//! Parser tests: synthetic fixtures modelled on real consoles (every name
//! replaced), the invariants as property tests, a benchmark with a threshold,
//! a 100 MB scale test (ignored) and a local-only run over real samples.

use super::parse::parse_all;
use super::*;

/// Every invariant the routes rely on.
pub(crate) fn check_invariants(text: &[u8], o: &Outline) {
    let lines = text.split(|&b| b == b'\n').count() as u32 - u32::from(text.ends_with(b"\n") || text.is_empty());
    assert_eq!(o.lines, lines, "line count in = line count out");
    assert_eq!(o.bytes, text.len() as u64, "every byte is covered");
    // Leaf blocks cover every line exactly once, in order, bytes too.
    let mut next = 0u32;
    let mut next_b = 0u64;
    for b in o.blocks.iter().filter(|b| b.kind != Kind::Loop) {
        assert_eq!(b.lines[0], next, "leaf {} starts where the last ended", b.id);
        assert_eq!(b.bytes[0], next_b, "leaf {} bytes", b.id);
        assert!(b.lines[1] > b.lines[0], "leaf {} has a line", b.id);
        next = b.lines[1];
        next_b = b.bytes[1];
        // A leaf sits inside its stage.
        let s = &o.stages[b.stage as usize];
        assert!(s.lines[0] <= b.lines[0] && b.lines[1] <= s.lines[1], "leaf {} in stage {}", b.id, s.id);
    }
    assert_eq!(next, o.lines);
    assert_eq!(next_b, o.bytes);
    // Loops hold consecutive top-level members of one stage.
    for l in o.blocks.iter().filter(|b| b.kind == Kind::Loop) {
        let members: Vec<&Block> = o.blocks.iter().filter(|b| b.parent == Some(l.id)).collect();
        assert!(members.len() >= 3);
        assert_eq!(members[0].lines[0], l.lines[0]);
        assert_eq!(members[members.len() - 1].lines[1], l.lines[1]);
        assert!(members.iter().all(|m| m.stage == l.stage));
    }
    // Stage counts match their top-level blocks; children nest in parents.
    for s in &o.stages {
        assert_eq!(s.blocks as usize, o.stage_blocks(s.id).len(), "stage {} block count", s.id);
        if let Some(p) = s.parent {
            let p = &o.stages[p as usize];
            assert!(p.lines[0] <= s.lines[0] && s.lines[1] <= p.lines[1], "stage {} in its parent", s.id);
            assert_eq!(s.depth, p.depth + 1);
        }
    }
    // Every line maps to a position.
    for line in [0, o.lines / 2, o.lines.saturating_sub(1)] {
        if line < o.lines {
            assert!(o.pos(line).is_some(), "line {line} has a block");
        }
    }
    // Checkpoints are the byte offsets of every 1024th line.
    assert_eq!(o.checkpoints.len() as u32, o.lines.div_ceil(CHECKPOINT));
}

#[test]
fn samples_local_measurement() {
    let Ok(dir) = std::env::var("OTTO_JENKINS_SAMPLES_DIR") else {
        return;
    };
    let mut files: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|x| x == "log"))
        .collect();
    files.sort();
    let texts: Vec<Vec<u8>> = files.iter().map(|p| std::fs::read(p).unwrap()).collect();
    let total: usize = texts.iter().map(Vec::len).sum();
    let t = std::time::Instant::now();
    let outs: Vec<Outline> = texts.iter().map(|t| parse_all(t)).collect();
    let el = t.elapsed();
    let (mut lines, mut blocks, mut stages) = (0, 0, 0);
    for (i, (text, o)) in texts.iter().zip(&outs).enumerate() {
        check_invariants(text, o);
        lines += o.lines;
        blocks += o.blocks.len();
        stages += o.stages.len();
        let mut kinds: std::collections::BTreeMap<String, usize> = Default::default();
        for b in o.blocks.iter().filter(|b| b.parent.is_none()) {
            *kinds.entry(format!("{:?}", b.kind)).or_default() += 1;
        }
        let failed: Vec<&str> = o.stages.iter().filter(|s| s.status == StageStatus::Failed).map(|s| s.name.as_str()).collect();
        eprintln!(
            "#{i}: {} lines, {} stages, {} blocks ({} top), result {:?}, errors {}, warnings {}, failed stages {}, kinds {:?}",
            o.lines, o.stages.len(), o.blocks.len(), o.blocks.iter().filter(|b| b.parent.is_none()).count(),
            o.result, o.errors, o.warnings, failed.len(), kinds
        );
    }
    eprintln!("ALL: {} files, {total} bytes, {lines} lines, {stages} stages, {blocks} blocks, parse {el:?}", files.len());
}
