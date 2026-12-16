#![forbid(unsafe_code)]
//! Isolated linear and physically nonlinear analysis worker: one JSON request on stdin, one JSON
//! response on stdout. It never reads or writes project files.
use prumo_solver::process::{
    MAX_INPUT_BYTES, MAX_OUTPUT_BYTES, PROTOCOL_VERSION, WORKER_NAME, WorkerRequest, WorkerResponse,
};
use std::io::{Read, Write};

fn main() {
    if let Err(error) = run() {
        eprintln!("Análise: {error}");
        std::process::exit(2);
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.as_slice() {
        [] => {}
        [flag] if flag == "--help" => {
            println!(
                "Prumo: motor de análise estática isolado (linear e não linear física)\nUso: {WORKER_NAME} < pedido.json > resultado.json\nUnidades SI. O resultado nunca aprova um projeto de engenharia."
            );
            return Ok(());
        }
        [flag] if flag == "--version" => {
            println!("{WORKER_NAME} {}", prumo_solver::ENGINE_VERSION);
            return Ok(());
        }
        _ => return Err("Argumento desconhecido.".into()),
    }
    let mut input = Vec::new();
    std::io::stdin()
        .lock()
        .take((MAX_INPUT_BYTES + 1) as u64)
        .read_to_end(&mut input)?;
    if input.len() > MAX_INPUT_BYTES {
        return Err("Entrada excede o limite.".into());
    }
    let request: WorkerRequest = serde_json::from_slice(&input)?;
    if request.protocol_version != PROTOCOL_VERSION || request.request_id.is_empty() {
        return Err("Versão de protocolo ou identidade de pedido incompatível.".into());
    }
    let result = prumo_solver::analyse(&request.input);
    let response = WorkerResponse {
        protocol_version: PROTOCOL_VERSION,
        request_id: request.request_id,
        worker: WORKER_NAME.into(),
        worker_version: prumo_solver::ENGINE_VERSION.into(),
        result,
    };
    let output = serde_json::to_vec(&response)?;
    if output.len() > MAX_OUTPUT_BYTES {
        return Err("Resposta excede o limite.".into());
    }
    std::io::stdout().lock().write_all(&output)?;
    Ok(())
}
