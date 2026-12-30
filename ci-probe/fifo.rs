// Does a reader stay in open() when the writer opens and closes at once?
use std::io::Write as _;
use std::sync::mpsc;
use std::time::Duration;
fn round(dir: &std::path::Path, n: usize, bytes: usize) -> bool {
    let path = dir.join(format!("p{bytes}-{n}"));
    assert!(std::process::Command::new("mkfifo").arg(&path).status().unwrap().success());
    let (sent, done) = mpsc::channel();
    let reader = path.clone();
    std::thread::spawn(move || {
        let got = std::fs::read(reader).unwrap();
        let _ = sent.send(got.len());
    });
    std::thread::sleep(Duration::from_millis(20));
    let mut pipe = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
    let _ = std::fs::remove_file(&path);
    let _ = pipe.write_all(&vec![b'\n'; bytes]);
    drop(pipe);
    match done.recv_timeout(Duration::from_secs(20)) {
        Ok(len) => { assert_eq!(len, bytes); true }
        Err(_) => false,
    }
}
fn main() {
    let dir = std::env::temp_dir().join(format!("fifo-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for _ in 0..std::thread::available_parallelism().unwrap().get() * 2 {
        std::thread::spawn(|| loop { std::hint::spin_loop() });
    }
    for bytes in [0, 100, 256 * 1024] {
        let rounds = 1000;
        let mut stuck = 0;
        for batch in 0..rounds / 50 {
            let hands: Vec<_> = (0..50).map(|i| { let d = dir.clone(); std::thread::spawn(move || round(&d, batch * 50 + i, bytes)) }).collect();
            stuck += hands.into_iter().filter(|_| true).map(|h| h.join().unwrap()).filter(|ok| !ok).count();
        }
        println!("{bytes} bytes: {stuck} of {rounds} readers never got through");
    }
}
