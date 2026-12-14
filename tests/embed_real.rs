//! The real bge-small model ranks related sentences closer than unrelated ones.
use vtuber::embed::{cosine, Bge, Embed, MODEL_DIR};

#[test]
fn related_sentences_are_closer() {
    if !std::path::Path::new(MODEL_DIR).join("model.onnx").exists() {
        eprintln!("skipping: run scripts/fetch-models.sh");
        return;
    }
    let m = Bge::load(MODEL_DIR).unwrap();
    let t = std::time::Instant::now();
    let a = m.embed("I really don't like scary movies").unwrap();
    let ms = t.elapsed().as_secs_f64() * 1000.0;
    let b = m.embed("The user hates horror films").unwrap();
    let c = m.embed("My favourite food is pizza").unwrap();
    let (ab, ac) = (cosine(&a, &b), cosine(&a, &c));
    eprintln!("related {ab:.3}, unrelated {ac:.3}, one embedding {ms:.1} ms");
    assert!(ab > ac + 0.1, "related {ab} vs unrelated {ac}");
}
