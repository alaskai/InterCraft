// The packaged build proves itself with `intercraft-mcp --self-test`, so this checks the
// same command on the build the tests made. It needs the worker's Python environment
// (see the README) and skips without it.

use std::process::Command;

fn python_ready() -> bool {
    if std::env::var_os("INTERCRAFT_PYTHON").is_some() {
        return true;
    }
    std::env::var_os("LOCALAPPDATA").is_some_and(|d| std::path::Path::new(&d).join("InterCraft/venv/Scripts/python.exe").exists())
}

#[test]
fn the_self_test_builds_a_block_with_the_worker() {
    if !python_ready() {
        eprintln!("skipping: the geometry worker's Python environment isn't set up");
        return;
    }
    let out = Command::new(env!("CARGO_BIN_EXE_intercraft-mcp")).arg("--self-test").output().unwrap();
    let said = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "{said}{}", String::from_utf8_lossy(&out.stderr));
    assert!(said.contains("ok: built a 10 x 20 x 30 block, volume 6000"), "{said}");
}
