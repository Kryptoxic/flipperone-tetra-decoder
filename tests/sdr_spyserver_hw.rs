// Ported from Rust-TETRA-Decoder 12780f6, tests/sdr_spyserver_hw.rs.
//! Explicit opt-in SpyServer hardware smoke test; never dials a server in CI.
use num_complex::Complex;
use std::time::{Duration, Instant};
use tetra::sdr::{self, Backend, DeviceInfo};

#[test]
#[ignore = "requires an explicitly configured SpyServer endpoint"]
fn spyserver_live_tuning_streaming_and_restart() {
    if std::env::var("TETRA_HW_TESTS").as_deref() != Ok("1") {
        return;
    }
    let endpoint =
        std::env::var("TETRA_SPYSERVER_ENDPOINT").expect("set the authorized SpyServer endpoint");
    let _ = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::DEBUG)
        .with_test_writer()
        .try_init();
    let mut info = DeviceInfo::new(Backend::SpyServer, 0, "SpyServer hardware test");
    info.args = Some(endpoint);
    let mut source = sdr::open(&info).expect("open SpyServer");
    eprintln!(
        "SpyServer device: {:?}; capabilities: {:?}",
        source.device(),
        source.capabilities()
    );
    let original_frequency = source.center_freq();
    eprintln!("Initial server IQ centre: {original_frequency} Hz");
    source
        .set_center_freq(421_387_500)
        .expect("tune verified carrier");
    source
        .set_sample_rate(3_000_000)
        .expect("select advertised sample rate");
    eprintln!(
        "Requested centre: {} Hz; selected rate: {} samples/s",
        source.center_freq(),
        source.sample_rate()
    );
    source.start_stream().expect("start IQ");
    let mut buffer = vec![Complex::new(0.0, 0.0); 8192];
    let mut samples = 0;
    let mut energy = 0.0_f64;
    let deadline = Instant::now() + Duration::from_secs(15);
    while samples < 65_536 && Instant::now() < deadline {
        let n = source.read(&mut buffer).expect("read IQ");
        for sample in &buffer[..n] {
            assert!(sample.re.is_finite() && sample.im.is_finite());
            energy += f64::from(sample.norm_sqr());
        }
        samples += n;
    }
    assert!(samples >= 65_536, "too few samples: {samples}");
    assert!(energy > 0.0, "received only zero-valued samples");
    source.set_center_freq(421_412_500).expect("live retune");
    source
        .set_center_freq(421_387_500)
        .expect("return to carrier");
    source.stop().expect("stop");
    source.start_stream().expect("restart");
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut restarted = false;
    while Instant::now() < deadline {
        if source.read(&mut buffer).expect("read after restart") > 0 {
            restarted = true;
            break;
        }
    }
    source.stop().expect("final stop");
    assert!(restarted, "restart produced no samples");
    eprintln!(
        "Received {samples} finite IQ samples; mean power={}",
        energy / samples as f64
    );
}
