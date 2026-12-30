//! W09 self-authored ONNX fixture: UINT8 activations x INT8 weights -> INT32.
//! This is not a language model. No external model or user data is loaded.
use ort::{session::Session, value::Tensor};
use std::{error::Error, path::PathBuf, time::Instant};

// Minimal deterministic protobuf writer for the fixture's ONNX ModelProto.
fn varint(out: &mut Vec<u8>, mut value: u64) {
    while value >= 128 {
        out.push((value as u8 & 127) | 128);
        value >>= 7;
    }
    out.push(value as u8);
}
fn number(out: &mut Vec<u8>, field: u64, value: u64) {
    varint(out, field << 3);
    varint(out, value);
}
fn bytes(out: &mut Vec<u8>, field: u64, value: &[u8]) {
    varint(out, (field << 3) | 2);
    varint(out, value.len() as u64);
    out.extend_from_slice(value);
}
fn value_info(name: &str, elem_type: u64, dimensions: &[u64]) -> Vec<u8> {
    let mut shape = vec![];
    for &dim in dimensions {
        let mut d = vec![];
        number(&mut d, 1, dim);
        bytes(&mut shape, 1, &d);
    }
    let mut tensor = vec![];
    number(&mut tensor, 1, elem_type);
    bytes(&mut tensor, 2, &shape);
    let mut ty = vec![];
    bytes(&mut ty, 1, &tensor);
    let mut vi = vec![];
    bytes(&mut vi, 1, name.as_bytes());
    bytes(&mut vi, 2, &ty);
    vi
}
fn model() -> Vec<u8> {
    let mut weights = vec![];
    number(&mut weights, 1, 2);
    number(&mut weights, 1, 1);
    number(&mut weights, 2, 3); // INT8
    bytes(&mut weights, 8, b"B");
    bytes(&mut weights, 9, &[253, 4]); // [-3, 4]
    let mut node = vec![];
    bytes(&mut node, 1, b"A");
    bytes(&mut node, 1, b"B");
    bytes(&mut node, 2, b"Y");
    bytes(&mut node, 4, b"MatMulInteger");
    let mut graph = vec![];
    bytes(&mut graph, 1, &node);
    bytes(&mut graph, 2, b"moxu-int8-smoke");
    bytes(&mut graph, 5, &weights);
    bytes(&mut graph, 11, &value_info("A", 2, &[1, 2])); // UINT8
    bytes(&mut graph, 12, &value_info("Y", 6, &[1, 1])); // INT32
    let mut opset = vec![];
    number(&mut opset, 2, 13);
    let mut m = vec![];
    number(&mut m, 1, 8);
    bytes(&mut m, 2, b"MoXu");
    bytes(&mut m, 7, &graph);
    bytes(&mut m, 8, &opset);
    m
}
fn main() -> Result<(), Box<dyn Error>> {
    let path = PathBuf::from(
        std::env::args_os()
            .nth(1)
            .ok_or("absolute verified runtime DLL required")?,
    );
    let path = path.canonicalize()?;
    let start = Instant::now();
    ort::init_from(path.to_str().ok_or("non-Unicode runtime path")?)
        .with_telemetry(false)
        .commit()?;
    let fixture = model();
    let mut session = Session::builder()?
        .with_intra_threads(2)?
        .commit_from_memory(&fixture)?;
    let setup = start.elapsed();
    let mut timings = Vec::new();
    for _ in 0..101 {
        let start = Instant::now();
        let inputs = Tensor::from_array(([1usize, 2], vec![2u8, 5]))?;
        let outputs = session.run(ort::inputs![inputs])?;
        let (shape, values) = outputs["Y"].try_extract_tensor::<i32>()?;
        assert_eq!(&shape[..], &[1, 1]);
        assert_eq!(values, &[14]);
        timings.push(start.elapsed().as_micros());
    }
    let cold = timings.remove(0);
    timings.sort_unstable();
    println!("CPU MatMulInteger synthetic inference: PASS; 101/101; setup_us={} first_us={} warm_p95_us={}", setup.as_micros(), cold, timings[94]);
    Ok(())
}
