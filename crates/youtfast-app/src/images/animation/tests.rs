use super::*;
pub(crate) fn gif() -> Vec<u8> {
    let mut bytes = Vec::new();
    {
        let mut encoder = image::codecs::gif::GifEncoder::new(&mut bytes);
        for (color, delay) in [([255, 0, 0, 255], 100), ([0, 0, 255, 255], 200)] {
            encoder
                .encode_frame(image::Frame::from_parts(
                    image::RgbaImage::from_pixel(2, 2, image::Rgba(color)),
                    0,
                    0,
                    image::Delay::from_numer_denom_ms(delay, 1),
                ))
                .unwrap();
        }
    }
    bytes
}

pub(crate) fn webp() -> Vec<u8> {
    fn chunk(bytes: &mut Vec<u8>, name: &[u8; 4], payload: &[u8]) {
        bytes.extend_from_slice(name);
        bytes.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        bytes.extend_from_slice(payload);
        if payload.len() % 2 == 1 {
            bytes.push(0);
        }
    }
    let mut chunks = Vec::new();
    // A synthetic 2x2 animated WebP container with two lossless frames.
    chunk(&mut chunks, b"VP8X", &[2, 0, 0, 0, 1, 0, 0, 1, 0, 0]);
    chunk(&mut chunks, b"ANIM", &[0; 6]);
    for (color, delay) in [([255, 0, 0], 100), ([0, 0, 255], 200)] {
        let mut still = Vec::new();
        image::codecs::webp::WebPEncoder::new_lossless(&mut still)
            .encode(&color.repeat(4), 2, 2, image::ExtendedColorType::Rgb8)
            .unwrap();
        let mut frame = vec![0, 0, 0, 0, 0, 0, 1, 0, 0, 1, 0, 0, delay, 0, 0, 2];
        frame.extend_from_slice(&still[12..]);
        chunk(&mut chunks, b"ANMF", &frame);
    }
    let mut bytes = b"RIFF".to_vec();
    bytes.extend_from_slice(&((chunks.len() + 4) as u32).to_le_bytes());
    bytes.extend_from_slice(b"WEBP");
    bytes.extend_from_slice(&chunks);
    bytes
}

#[test]
fn gif_webp_colors_delays_and_static_webp() {
    for bytes in [gif(), webp()] {
        let budget = Arc::new(Budget::default());
        let mut stream = Stream::new(
            bytes.into(),
            Arc::new(AtomicBool::new(false)),
            budget.clone(),
        )
        .unwrap();
        let clip = prepare(&mut stream).unwrap();
        assert!(!clip.streaming);
        assert_eq!(clip.frames.len(), 2);
        assert_eq!(clip.frames[0].image.pixels()[0], egui::Color32::RED);
        assert_eq!(clip.frames[1].image.pixels()[0], egui::Color32::BLUE);
        assert_eq!(clip.frames[0].delay, Duration::from_millis(100));
        assert_eq!(clip.frames[1].delay, Duration::from_millis(200));
        drop((stream, clip));
        assert_eq!(budget.0.load(Ordering::Relaxed), 0);
    }
    let mut bytes = Vec::new();
    image::codecs::webp::WebPEncoder::new_lossless(&mut bytes)
        .encode(&[255, 0, 0], 1, 1, image::ExtendedColorType::Rgb8)
        .unwrap();
    let mut stream = Stream::new(
        bytes.into(),
        Arc::new(AtomicBool::new(false)),
        Arc::new(Budget::default()),
    )
    .unwrap();
    assert_eq!(prepare(&mut stream).unwrap().frames.len(), 1);
}

#[test]
fn large_animation_streams_without_truncating_its_frames() {
    let budget = Arc::new(Budget::default());
    let cancelled = Arc::new(AtomicBool::new(false));
    let mut stream = Stream::new(gif().into(), cancelled, budget.clone()).unwrap();
    stream.frame_budget = Duration::MAX;
    // Model a 173-frame, 498x452 canvas (149 MiB if retained at source size).
    stream.frames = image::Frames::new(Box::new((0..173).map(|n| {
        Ok(image::Frame::from_parts(
            image::RgbaImage::from_pixel(498, 452, image::Rgba([n as u8, 0, 0, 255])),
            0,
            0,
            image::Delay::from_numer_denom_ms(50, 1),
        ))
    })));
    let clip = prepare(&mut stream).unwrap();
    assert!(clip.streaming);
    let mut count = clip.frames.len();
    drop(clip);
    while stream.frame().unwrap().is_some() {
        count += 1;
    }
    assert_eq!(count, 173);
    drop(stream);
    assert_eq!(budget.0.load(Ordering::Relaxed), 0);
}

#[test]
fn budget_is_global_and_cancellation_releases_memory() {
    let budget = Arc::new(Budget::default());
    let lease = budget.reserve(GLOBAL_BYTES - 16).unwrap();
    assert!(budget.reserve(17).is_err());
    drop(lease);
    let cancel = Arc::new(AtomicBool::new(false));
    let mut stream = Stream::new(gif().into(), cancel.clone(), budget.clone()).unwrap();
    cancel.store(true, Ordering::Relaxed);
    assert!(prepare(&mut stream).is_err());
    drop(stream);
    assert_eq!(budget.0.load(Ordering::Relaxed), 0);
    assert!(
        Stream::new(
            Arc::from(&b"GIF89a"[..]),
            Arc::new(AtomicBool::new(false)),
            budget
        )
        .is_err()
    );
}
fn draw(ctx: &Context, bytes: Arc<[u8]>, time: f64, events: Vec<egui::Event>) {
    let mut output = ctx.run_ui(
        egui::RawInput {
            time: Some(time),
            events,
            screen_rect: Some(Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(400.0, 260.0),
            )),
            ..Default::default()
        },
        |ui| {
            let rect = Rect::from_min_size(egui::pos2(10.0, 10.0), egui::vec2(320.0, 200.0));
            show(ui, "synthetic", bytes.clone(), rect, Locale::English);
        },
    );
    output.textures_delta.clear();
}

#[test]
fn rendered_animation_reuses_texture_pauses_and_releases_offscreen_work() {
    let ctx = Context::default();
    install(&ctx);
    let bytes: Arc<[u8]> = webp().into();
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        draw(&ctx, bytes.clone(), 0.0, Vec::new());
        if manager(&ctx).lock().unwrap().entries["synthetic"]
            .texture
            .is_some()
        {
            break;
        }
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(5));
    }
    let m = manager(&ctx);
    let texture = m.lock().unwrap().entries["synthetic"]
        .texture
        .as_ref()
        .unwrap()
        .id();
    assert_eq!(
        m.lock().unwrap().entries["synthetic"]
            .current
            .as_ref()
            .unwrap()
            .image
            .pixels()[0],
        egui::Color32::RED
    );
    draw(&ctx, bytes.clone(), 0.15, Vec::new());
    assert_eq!(
        m.lock().unwrap().entries["synthetic"]
            .current
            .as_ref()
            .unwrap()
            .image
            .pixels()[0],
        egui::Color32::BLUE
    );
    assert_eq!(
        m.lock().unwrap().entries["synthetic"]
            .texture
            .as_ref()
            .unwrap()
            .id(),
        texture
    );
    let control = egui::pos2(170.0, 198.0);
    let pointer = |pressed| egui::Event::PointerButton {
        pos: control,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    draw(
        &ctx,
        bytes.clone(),
        0.16,
        vec![egui::Event::PointerMoved(control), pointer(true)],
    );
    draw(&ctx, bytes.clone(), 0.17, vec![pointer(false)]);
    assert!(m.lock().unwrap().entries["synthetic"].paused);
    draw(&ctx, bytes, 1.0, Vec::new());
    assert_eq!(
        m.lock().unwrap().entries["synthetic"]
            .current
            .as_ref()
            .unwrap()
            .image
            .pixels()[0],
        egui::Color32::BLUE
    );
    for _ in 0..3 {
        let mut output = ctx.run_ui(Default::default(), |_| {});
        output.textures_delta.clear();
        sweep(&ctx);
    }
    assert!(m.lock().unwrap().entries.is_empty());
    let budget = m.lock().unwrap().budget.clone();
    while budget.0.load(Ordering::Relaxed) != 0 {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn finite_loops_and_partial_corruption_keep_a_safe_preview() {
    let mut bytes = webp();
    let anim = bytes
        .windows(4)
        .position(|window| window == b"ANIM")
        .unwrap();
    bytes[anim + 12] = 2; // two complete passes
    let mut stream = Stream::new(
        bytes.into(),
        Arc::new(AtomicBool::new(false)),
        Arc::new(Budget::default()),
    )
    .unwrap();
    assert!(matches!(stream.loops,LoopCount::Finite(n) if n.get()==2));
    assert!(stream.frame().unwrap().is_some());
    assert!(stream.frame().unwrap().is_some());
    assert!(stream.next().unwrap().is_some());
    assert!(stream.next().unwrap().is_some());
    assert!(stream.next().unwrap().is_none());
    stream.frames = image::Frames::new(Box::new(
        [
            Ok(image::Frame::new(image::RgbaImage::from_pixel(
                2,
                2,
                image::Rgba([255, 0, 0, 255]),
            ))),
            Err(image::ImageError::IoError(std::io::Error::other(
                "synthetic",
            ))),
        ]
        .into_iter(),
    ));
    let clip = prepare(&mut stream).unwrap();
    assert_eq!(clip.frames.len(), 1);
    assert_eq!(clip.preview_error, Some("animation: invalid data"));
}
#[test]
fn long_tiny_animations_continue_after_the_preparation_work_limit() {
    let mut stream = Stream::new(
        gif().into(),
        Arc::new(AtomicBool::new(false)),
        Arc::new(Budget::default()),
    )
    .unwrap();
    stream.frame_budget = Duration::MAX;
    stream.frames = image::Frames::new(Box::new(
        (0..600).map(|_| Ok(image::Frame::new(image::RgbaImage::new(1, 1)))),
    ));
    let clip = prepare(&mut stream).unwrap();
    assert!(clip.streaming);
    let mut count = clip.frames.len();
    drop(clip);
    while stream.frame().unwrap().is_some() {
        count += 1;
    }
    assert_eq!(count, 600);
}
#[test]
fn only_consecutive_slow_frames_stop_an_animation() {
    let budget = Duration::from_millis(200);
    let (slow, fast) = (Duration::from_millis(250), Duration::from_millis(5));
    let mut streak = 0;
    for elapsed in [slow, slow, fast, slow] {
        streak = slow_streak(streak, elapsed, budget);
    }
    assert!(streak < SLOW_FRAMES);
    for _ in 0..SLOW_FRAMES {
        streak = slow_streak(streak, slow, budget);
    }
    assert!(streak >= SLOW_FRAMES);

    let mut stream = Stream::new(
        gif().into(),
        Arc::new(AtomicBool::new(false)),
        Arc::new(Budget::default()),
    )
    .unwrap();
    stream.slow = SLOW_FRAMES;
    assert!(matches!(
        stream.frame(),
        Err("animation: decode budget reached")
    ));
}
