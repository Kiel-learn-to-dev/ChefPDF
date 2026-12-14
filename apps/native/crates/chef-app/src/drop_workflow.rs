//! Kéo file lên quy trình ở màn hình Start (TASKS_RUST R5.68; FEATURES O8). Logic thuần: đọc danh sách
//! quy trình mẫu của lõi, lọc đường dẫn thả vào và dựng tham số `workflow.run`.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use chef_rpc::Supervisor;
use serde_json::{Value, json};

use crate::drop::validate_paths;
use crate::process::{JobFail, JobSlot, Target, run_blocking};
use crate::workflow_model::{
    RunReport, needs_more_files, needs_workflow_review, read_run_report, read_validation,
};

/// Một quy trình hiện thành thẻ ở màn hình Start.
#[derive(Debug, Clone, PartialEq)]
pub struct WorkflowTile {
    pub name: String,
    pub flow: Value,
}

/// Quy trình mẫu của lõi (`core/chef_core/resources/workflows`), nhúng lúc build để màn hình Start hiện ô ngay
/// mà không khởi động chef-core (R3.03: lõi chỉ chạy khi cần). Danh sách và thứ tự giống `workflow.samples`.
const EMBEDDED_SAMPLES: [&str; 5] = [
    include_str!("../../../../../core/chef_core/resources/workflows/01-nop-ho-so-online.json"),
    include_str!("../../../../../core/chef_core/resources/workflows/02-phat-hanh-van-ban.json"),
    include_str!("../../../../../core/chef_core/resources/workflows/03-chup-sach.json"),
    include_str!("../../../../../core/chef_core/resources/workflows/04-gui-ban-sao-gon.json"),
    include_str!("../../../../../core/chef_core/resources/workflows/05-ra-word.json"),
];

/// Ô quy trình mẫu cho màn hình Start, đọc từ bản nhúng; `workflow.run` kiểm lại quy trình khi chạy.
pub fn embedded_tiles() -> Vec<WorkflowTile> {
    EMBEDDED_SAMPLES
        .iter()
        .filter_map(|raw| {
            let flow: Value = serde_json::from_str(raw).ok()?;
            let name = flow.get("name")?.as_str()?.to_string();
            Some(WorkflowTile { name, flow })
        })
        .collect()
}

/// Kết quả lọc các đường dẫn được thả: `params` là tham số `workflow.run`, `rejected` là lý do bỏ.
#[derive(Debug, Clone, PartialEq)]
pub struct DropPlan {
    pub params: Option<Value>,
    pub accepted: usize,
    pub rejected: Vec<String>,
}

/// Một file thì chạy đúng quy trình trên file đó; nhiều file thì cùng một lô `workflow.run`. File
/// không phải PDF hoặc không đọc được bị bỏ riêng, không làm hỏng các file còn lại.
pub fn plan_drop(tile: &WorkflowTile, paths: Vec<PathBuf>) -> DropPlan {
    let batch = validate_paths(paths);
    let files: Vec<Value> = batch
        .accepted
        .iter()
        .map(|p| json!({ "path": p.to_string_lossy() }))
        .collect();
    let accepted = files.len();
    DropPlan {
        params: (accepted > 0).then(|| {
            json!({
                "workflow": tile.flow,
                "files": files,
                "variables": tile.flow.get("variables").cloned().unwrap_or_else(|| json!({})),
            })
        }),
        accepted,
        rejected: batch.rejected,
    }
}

/// Kết quả một lần thả.
#[derive(Debug, Clone, PartialEq)]
pub enum DropOutcome {
    Ran(RunReport),
    /// Quy trình ghép cần ít nhất 2 file.
    NeedsMoreFiles,
    /// Quy trình cần người xem lại trước khi chạy (cảnh báo, thiếu biến, ghi đè file gốc…).
    NeedsReview,
    Failed(String),
}

/// Chạy trên luồng nền: kiểm `workflow.validate` rồi `workflow.run`, như bản Electron.
pub fn run_drop(
    supervisor: &Arc<Mutex<Supervisor>>,
    tile: &WorkflowTile,
    params: &Value,
    slot: &JobSlot,
) -> DropOutcome {
    let count = params
        .get("files")
        .and_then(Value::as_array)
        .map_or(0, Vec::len);
    if needs_more_files(&tile.flow, count) {
        return DropOutcome::NeedsMoreFiles;
    }
    let validate = json!({ "workflow": tile.flow, "variables": params["variables"] });
    let report = match run_blocking(
        supervisor,
        &Target::None,
        "workflow.validate",
        &validate,
        slot,
    ) {
        Ok(ok) => read_validation(&ok.data),
        Err(JobFail::Failed(message)) => return DropOutcome::Failed(message),
        Err(JobFail::Cancelled) => return DropOutcome::Failed("đã hủy".into()),
    };
    if needs_workflow_review(&tile.flow, &report) {
        return DropOutcome::NeedsReview;
    }
    match run_blocking(supervisor, &Target::None, "workflow.run", params, slot) {
        Ok(ok) => DropOutcome::Ran(read_run_report(&ok.data)),
        Err(JobFail::Failed(message)) => DropOutcome::Failed(message),
        Err(JobFail::Cancelled) => DropOutcome::Failed("đã hủy".into()),
    }
}

/// Dòng kết quả cho thanh thông báo ở màn hình Start.
pub fn summary(name: &str, report: &RunReport) -> String {
    let mut text = format!("{name}: xong {}", report.done);
    if report.failed > 0 {
        text.push_str(&format!(", lỗi {}", report.failed));
    }
    if report.skipped > 0 {
        text.push_str(&format!(", bỏ qua {}", report.skipped));
    }
    text
}

#[cfg(test)]
mod tests {
    #[test]
    fn embedded_samples_cover_every_core_sample_file() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../../core/chef_core/resources/workflows");
        let files = std::fs::read_dir(dir)
            .unwrap()
            .filter_map(Result::ok)
            .filter(|e| e.path().extension().is_some_and(|x| x == "json"))
            .count();
        let tiles = super::embedded_tiles();
        assert_eq!(
            tiles.len(),
            files,
            "thêm mẫu mới thì thêm vào EMBEDDED_SAMPLES"
        );
        assert!(
            tiles
                .iter()
                .all(|t| !t.name.is_empty() && t.flow.get("steps").is_some())
        );
    }

    use super::*;
    use crate::workflow_model::read_run_report;

    fn tile() -> WorkflowTile {
        WorkflowTile {
            name: "Nhẹ".into(),
            flow: json!({"id": "w", "steps": []}),
        }
    }

    #[test]
    fn one_file_and_many_files_build_one_run() {
        let dir = std::env::temp_dir().join(format!("chef-drop-wf-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let a = dir.join("a.pdf");
        let b = dir.join("b.pdf");
        std::fs::write(&a, b"%PDF-1.4").unwrap();
        std::fs::write(&b, b"%PDF-1.4").unwrap();

        let one = plan_drop(&tile(), vec![a.clone()]);
        assert_eq!(one.accepted, 1);
        let params = one.params.unwrap();
        assert_eq!(params["files"].as_array().unwrap().len(), 1);
        assert_eq!(params["workflow"]["id"], "w");

        let many = plan_drop(&tile(), vec![a, b]);
        assert_eq!(many.accepted, 2);
        assert_eq!(many.params.unwrap()["files"].as_array().unwrap().len(), 2);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn bad_files_are_rejected_without_losing_good_ones() {
        let dir = std::env::temp_dir().join(format!("chef-drop-wf-bad-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let good = dir.join("ok.pdf");
        std::fs::write(&good, b"%PDF-1.4").unwrap();
        let txt = dir.join("note.txt");
        std::fs::write(&txt, b"x").unwrap();

        let plan = plan_drop(&tile(), vec![txt.clone(), good, dir.join("missing.pdf")]);
        assert_eq!(plan.accepted, 1);
        assert_eq!(plan.rejected.len(), 2);

        let none = plan_drop(&tile(), vec![txt]);
        assert!(none.params.is_none());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn summary_mentions_failures_only_when_present() {
        let report = read_run_report(&json!({"results": [
            {"path": "a", "status": "done"},
            {"path": "b", "status": "failed"},
        ]}));
        assert_eq!(summary("Nhẹ", &report), "Nhẹ: xong 1, lỗi 1");
        let clean = read_run_report(&json!({"results": [{"path": "a", "status": "done"}]}));
        assert_eq!(summary("Nhẹ", &clean), "Nhẹ: xong 1");
    }
}
