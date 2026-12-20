//! `osf jobs list`, checked against the one jobs registry and the agent list.

mod common;
use common::{isolated_home, run_osf, TempDir};
use std::path::PathBuf;

type Row = serde_json::Value;

fn field<'a>(row: &'a Row, key: &str) -> &'a Row {
    row.get(key)
        .unwrap_or_else(|| panic!("no field {key} in {row}"))
}

fn list_json() -> Vec<Row> {
    let home = isolated_home("jobs-list-json");
    let dir = TempDir::new("jobs-list-json");
    let out = run_osf(&dir, &home, &["jobs", "list", "--json"]);
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let rows: serde_json::Value = serde_json::from_slice(&out.stdout).expect("JSON output");
    rows.as_array().expect("an array").clone()
}

#[test]
fn list_json_returns_every_job_with_its_entry_point_and_proof_rows() {
    let rows = list_json();
    assert_eq!(rows.len(), osf::jobs::JOBS.len());
    for (row, job) in rows.iter().zip(osf::jobs::JOBS) {
        assert_eq!(field(row, "name"), job.name);
        assert_eq!(field(row, "summary"), job.summary);
        assert_eq!(
            serde_json::from_value::<Option<String>>(field(row, "skill").clone())
                .expect("skill string or null"),
            job.skill.map(str::to_string)
        );
        assert_eq!(
            serde_json::from_value::<Option<String>>(field(row, "command").clone())
                .expect("command string or null"),
            job.command.map(str::to_string)
        );
        assert_eq!(
            field(row, "proven").as_array().expect("proven array").len(),
            job.proven.len()
        );
    }
}

#[test]
fn every_job_has_a_unique_name_and_an_existing_entry_point() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut names = std::collections::BTreeSet::new();
    for job in osf::jobs::JOBS {
        assert!(names.insert(job.name), "duplicate job name {}", job.name);
        assert!(
            job.skill.is_some() || job.command.is_some(),
            "job {} has no entry point",
            job.name
        );
        if let Some(skill) = job.skill {
            let path = root.join(skill);
            assert!(
                path.is_file(),
                "skill path does not exist: {}",
                path.display()
            );
        }
    }
}

#[test]
fn every_proven_agent_comes_from_the_one_agent_list() {
    for job in osf::jobs::JOBS {
        for proof in job.proven {
            assert!(
                osf::agents::AGENTS.iter().any(|a| a.name == proof.agent),
                "job {} names an agent outside AGENTS: {}",
                job.name,
                proof.agent
            );
            assert!(
                !proof.evidence.trim().is_empty(),
                "job {} has a proof with no evidence",
                job.name
            );
        }
    }
}

#[test]
fn the_text_table_lists_every_job_and_says_none_when_no_proof_is_recorded() {
    let home = isolated_home("jobs-list-text");
    let dir = TempDir::new("jobs-list-text");
    let out = run_osf(&dir, &home, &["jobs", "list"]);
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let text = String::from_utf8_lossy(&out.stdout);
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), osf::jobs::JOBS.len() + 1, "{text}");
    let header = lines.first().expect("a header");
    assert!(
        header.starts_with("job") && header.contains("proven agents"),
        "{text}"
    );
    for (line, job) in lines.iter().skip(1).zip(osf::jobs::JOBS) {
        assert!(line.starts_with(job.name), "{text}");
        if job.proven.is_empty() {
            assert!(line.contains("none"), "expected none in: {line}");
        }
    }
}
