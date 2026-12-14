//! Host file reader used by the reference and IFC import panels: only regular
//! files, never links, pipes or devices, with a byte limit.

use prumo_app::read_regular_host_file;

#[test]
fn regular_file_within_limit_is_read() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.ifc");
    std::fs::write(&path, b"ISO-10303-21;").unwrap();
    assert_eq!(
        read_regular_host_file(&path, 64, "teste").unwrap(),
        b"ISO-10303-21;"
    );
}

#[test]
fn oversized_file_is_refused_before_reading() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("grande.dxf");
    std::fs::write(&path, vec![b'0'; 65]).unwrap();
    let error = read_regular_host_file(&path, 64, "teste").unwrap_err();
    assert!(error.to_string().contains("excede o limite"), "{error}");
}

#[cfg(unix)]
#[test]
fn symbolic_link_and_named_pipe_are_refused_without_opening() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("alvo.ifc");
    std::fs::write(&target, b"x").unwrap();
    let link = dir.path().join("link.ifc");
    std::os::unix::fs::symlink(&target, &link).unwrap();
    let error = read_regular_host_file(&link, 64, "teste").unwrap_err();
    assert!(error.to_string().contains("arquivo regular"), "{error}");
    // Opening a FIFO for reading blocks until a writer appears; the reader
    // must refuse it from the metadata alone. A hang here fails by timeout.
    let fifo = dir.path().join("fila.ifc");
    let status = std::process::Command::new("mkfifo")
        .arg(&fifo)
        .status()
        .expect("mkfifo disponível no ambiente de teste");
    assert!(status.success());
    let (sender, receiver) = std::sync::mpsc::channel();
    let path = fifo.clone();
    std::thread::spawn(move || {
        let _ = sender.send(read_regular_host_file(&path, 64, "teste").map(|_| ()));
    });
    let result = receiver
        .recv_timeout(std::time::Duration::from_secs(5))
        .expect("leitura de FIFO não pode bloquear");
    assert!(result.unwrap_err().to_string().contains("arquivo regular"));
}
