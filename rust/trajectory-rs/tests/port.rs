//! What the recorded cases cannot name on their own: values read off a real JDK 11 (`java.util.Random`, `String.format`),
//! the rounding rules of `Math.round`, and the paths of the generator that its callers cannot reach (a profile that was
//! never made, a one-point path). Every expected value here comes from running the original.

use trajectory_rs::port::*;

fn p(x: i32, y: i32, t: i64) -> Point {
    Point { x, y, t }
}

/// A config of the defaults, with `tweak` applied to the arrays.
fn config(tweak: impl FnOnce(&mut [i32; 11], &mut [f64; 7])) -> Config {
    let mut ints = [3, 5, 5, 250, 50, 120, 1800, 100, 200, 1, 1];
    let mut doubles = [1.5, 2.0, 0.7, 0.3, 0.15, 0.6, 0.0];
    tweak(&mut ints, &mut doubles);
    Config::from_arrays(&ints, &doubles, "NONE")
}

type RandomVector = (
    i64,
    [i32; 6],
    [i32; 2],
    [i32; 4],
    [u64; 3],
    [u64; 5],
    [i32; 2],
);

/// For each seed: `nextInt(3)` x6, `nextInt(16)` x2, `nextInt(1_500_000_000)` x4 (a bound that rejects about 30% of
/// the draws), `nextDouble` x3, `nextGaussian` x5 (as raw bits), `nextInt(3)` x2, in that order, from `new Random(seed)`.
#[rustfmt::skip]
const RANDOM: [RandomVector; 8] = [
    (0, [0, 1, 1, 2, 2, 2], [8, 1], [1283218719, 715581077, 542832677, 827187473], [0x3fe39dfd2fe0f499, 0x3fef7341ef0890d8, 0x3f97a2c4f0f5b4e0], [0xbfedd8a856f4e548, 0xbfe13b147836ee02, 0xbfed55dbe7f0c16e, 0x3ff6cb6b238602a6, 0x3fd9ed5fa1ffc0ee], [2, 0]),
    (1, [0, 1, 1, 0, 2, 1], [5, 10], [13136569, 327998473, 342691263, 1189861234], [0x3fee4f6bb749a067, 0x3fedfc93b3e58e11, 0x3fd96b4dee9f9788], [0xbfef230b0f2e04c3, 0xbff506ddea89f633, 0x3f91c1199a86e11b, 0xbff06e6e96efa681, 0x3ff2c601529108a7], [2, 0]),
    (42, [2, 0, 0, 2, 0, 1], [4, 11], [1429255519, 196118093, 969067502, 791955276], [0x3fd86cd7246976ce, 0x3fe617f7c3b59000, 0x3fe8630aee436200], [0xbfba7e1d0ed2ceed, 0x3fe7b05461300a1d, 0x3fd82b268ff9476a, 0xbfdc5072f40bac52, 0xbfe91e058a6f2f57], [2, 0]),
    (-1, [2, 2, 0, 2, 2, 0], [6, 6], [121412731, 665220512, 121954317, 149520196], [0x3fb51643ec2a8d08, 0x3fe72242b7388ef3, 0x3fe1e5d005da2b68], [0x3fc4495fa2f644ac, 0x3fe5fd8492381630, 0x3fe356706839de87, 0xbff53d44345f1fb9, 0xbfde2bc7245c4266], [1, 2]),
    (i64::MIN, [0, 1, 1, 2, 2, 2], [8, 1], [1283218719, 715581077, 542832677, 827187473], [0x3fe39dfd2fe0f499, 0x3fef7341ef0890d8, 0x3f97a2c4f0f5b4e0], [0xbfedd8a856f4e548, 0xbfe13b147836ee02, 0xbfed55dbe7f0c16e, 0x3ff6cb6b238602a6, 0x3fd9ed5fa1ffc0ee], [2, 0]),
    (i64::MAX, [2, 2, 0, 2, 2, 0], [6, 6], [121412731, 665220512, 121954317, 149520196], [0x3fb51643ec2a8d08, 0x3fe72242b7388ef3, 0x3fe1e5d005da2b68], [0x3fc4495fa2f644ac, 0x3fe5fd8492381630, 0x3fe356706839de87, 0xbff53d44345f1fb9, 0xbfde2bc7245c4266], [1, 2]),
    (123456789, [1, 0, 2, 1, 0, 1], [14, 6], [925572887, 771983441, 1052992961, 1020854664], [0x3f905eab7cb905e0, 0x3fde9bee81d5d120, 0x3fbe267fcfecd308], [0x40026561fd57496f, 0x3f82a270d67627eb, 0xbfbeb0540cb4a0e0, 0x3fe2c8675e6c1196, 0x3fe46e23d09ad4aa], [2, 1]),
    (2211180237855609277, [1, 1, 1, 1, 2, 0], [6, 11], [137416628, 577934612, 494349247, 466577739], [0x3fe6c66e579ceaa0, 0x3fee8d298d054277, 0x3fe767991f8278cb], [0x3fdcd852106718e7, 0x3fda65986e1e905a, 0xbfb5b682a8644ac9, 0x3fedbd8ddb1276a4, 0x3fe4ca7fe5271038], [1, 0]),
];

#[test]
fn random_draws_what_the_jdk_draws() {
    for (seed, by3, by16, by_big, doubles, gaussians, by3_again) in RANDOM {
        let mut random = JavaRandom::new(seed);
        assert_eq!(by3.map(|_| random.next_int_bound(3)), by3, "seed {seed}");
        assert_eq!(by16.map(|_| random.next_int_bound(16)), by16, "seed {seed}");
        assert_eq!(
            by_big.map(|_| random.next_int_bound(1_500_000_000)),
            by_big,
            "seed {seed}"
        );
        assert_eq!(
            doubles.map(|_| random.next_double().to_bits()),
            doubles,
            "seed {seed}"
        );
        assert_eq!(
            gaussians.map(|_| random.next_gaussian().to_bits()),
            gaussians,
            "seed {seed}"
        );
        assert_eq!(
            by3_again.map(|_| random.next_int_bound(3)),
            by3_again,
            "seed {seed}"
        );
    }
}

#[test]
fn random_continues_a_random_read_mid_stream() {
    // `new Random(7)` after one nextGaussian (which caches a second) and one nextInt(3), read through reflection.
    let mut random =
        JavaRandom::from_state(98040464099841, true, f64::from_bits(0x3fed36481aa1642a));
    assert_eq!(random.next_gaussian().to_bits(), 0x3fed36481aa1642a);
    assert_eq!(random.next_gaussian().to_bits(), 0xbfb0d77b193fe01b);
    assert_eq!(random.next_int_bound(3), 0);
    assert_eq!(random.next_double().to_bits(), 0x3fd685c58f3e147a);
}

#[test]
fn set_seed_forgets_the_cached_gaussian() {
    let mut random = JavaRandom::new(5);
    random.next_gaussian();
    random.set_seed(9);
    assert_eq!(random.next_gaussian().to_bits(), 0x3fe8c716fa5dc425);
}

fn blended_x(a: i32, b: i32, weights: [f64; 2]) -> i32 {
    blend(&[vec![p(a, 0, 0); 2], vec![p(b, 0, 0); 2]], &weights).unwrap()[0].x
}

#[test]
fn blend_rounds_as_jdk_11_does() {
    // 0.49999999999999994 is 0 to Math.round, where floor(x + 0.5) says 1
    assert_eq!(blended_x(1, 0, [0.49999999999999994, 0.0]), 0);
    assert_eq!(blended_x(1, 0, [0.5, 0.0]), 1);
    assert_eq!(blended_x(-1, 0, [0.5, 0.0]), 0);
    assert_eq!(blended_x(-3, 0, [0.5, 0.0]), -1);
    assert_eq!(blended_x(-5, 0, [0.5, 0.0]), -2);
    assert_eq!(blended_x(3, 0, [0.5, 0.0]), 2);
    assert_eq!(blended_x(5, 0, [0.5, 0.0]), 3);
    // a long that does not fit an int wraps in the cast: (int) 12884901882L
    assert_eq!(blended_x(i32::MAX, i32::MAX, [3.0, 3.0]), -6);
    // NaN is 0, infinity saturates and the int cast then takes the low word
    assert_eq!(blended_x(1, 1, [f64::NAN, 0.5]), 0);
    assert_eq!(blended_x(1, 1, [f64::INFINITY, 0.5]), -1);
}

#[test]
fn blend_cuts_the_time_after_each_weighted_addition() {
    // time += ts * w truncates to a long at every step: 500.5 -> 500, then 500 + 500.5 -> 1000 (not 1001)
    let paths = [vec![p(0, 0, 1001); 2], vec![p(0, 0, 1001); 2]];
    assert_eq!(blend(&paths, &[0.5, 0.5]).unwrap()[0].t, 1000);
}

#[test]
fn blend_of_one_path_is_that_path_and_of_none_is_none() {
    let path = vec![p(1, 2, 3), p(4, 5, 6)];
    assert_eq!(blend(std::slice::from_ref(&path), &[]).unwrap(), path);
    assert_eq!(blend(&[], &[]).unwrap(), vec![]);
}

#[test]
fn blend_stretches_the_shorter_paths_and_throws_where_the_original_does() {
    let long = vec![p(0, 0, 0), p(10, 0, 10), p(20, 0, 20)];
    let short = vec![p(0, 0, 0), p(20, 0, 20)];
    assert_eq!(
        blend(&[long.clone(), short.clone()], &[0.5, 0.5]).unwrap(),
        vec![p(0, 0, 0), p(10, 0, 10), p(20, 0, 20)]
    );
    let empty = blend(&[vec![], short.clone()], &[0.5, 0.5]).unwrap_err();
    assert_eq!(
        (empty.class, empty.message),
        ("java.lang.IndexOutOfBoundsException", None)
    );
    let weights = blend(&[long, short], &[0.5]).unwrap_err();
    assert_eq!(
        (weights.class, weights.message),
        ("java.lang.ArrayIndexOutOfBoundsException", None)
    );
}

#[test]
fn warp_turns_and_scales_a_path_onto_its_target() {
    let source = [p(0, 0, 0), p(5, 0, 25), p(10, 0, 50)];
    // east to south: a turn of a quarter and a scale of 10; the middle point is at (3e-15, 50) and rounds to (0, 50)
    assert_eq!(
        warp(&source, 100, 100, 100, 200, 1000),
        vec![p(100, 100, 1000), p(100, 150, 1025), p(100, 200, 1050)]
    );
    // fewer than two points: a straight 100 ms path
    assert_eq!(
        warp(&[p(1, 1, 5)], 10, 20, 30, 40, 7),
        vec![p(10, 20, 7), p(30, 40, 107)]
    );
    assert_eq!(
        warp(&[], 10, 20, 30, 40, 7),
        vec![p(10, 20, 7), p(30, 40, 107)]
    );
}

#[test]
fn warp_rounds_as_the_java_cosine_does_where_a_platform_libm_is_a_bit_out() {
    // A recorded path of 88 by -44 laid onto 56 by -82: a turn of -0.5079733948077836, whose cosine is 0.8737320572754272
    // (Java's, and the correctly rounded one) where Windows' libm gives ...274. The point (79, -37) lands exactly on
    // 51.5 in exact arithmetic and on 51.49999999999999 with the right cosine, so it rounds down to x = 343, not 344.
    let source = [
        p(676, 44, 1700000628840),
        p(677, 43, 1700000628861),
        p(681, 42, 1700000628883),
        p(687, 39, 1700000628905),
        p(694, 36, 1700000628927),
        p(702, 32, 1700000628948),
        p(711, 28, 1700000628970),
        p(721, 23, 1700000628992),
        p(730, 19, 1700000629014),
        p(739, 14, 1700000629036),
        p(747, 10, 1700000629036),
        p(755, 7, 1700000629079),
        p(759, 3, 1700000629101),
        p(763, 1, 1700000629123),
        p(764, 0, 1700000629145),
    ];
    let java = vec![
        p(292, 134, 126910),
        p(292, 133, 126931),
        p(295, 130, 126953),
        p(299, 124, 126975),
        p(304, 118, 126997),
        p(309, 111, 127018),
        p(315, 103, 127040),
        p(321, 93, 127062),
        p(327, 85, 127084),
        p(333, 77, 127106),
        p(338, 69, 127106),
        p(343, 63, 127149),
        p(345, 57, 127171),
        p(348, 53, 127193),
        p(348, 52, 127215),
    ];
    assert_eq!(warp(&source, 292, 134, 348, 52, 126910), java);
}

fn east(length: i32, millis: i64) -> Vec<Point> {
    (0..5)
        .map(|i| p(length / 4 * i, 0, millis / 4 * i64::from(i)))
        .collect()
}

#[test]
fn find_similar_ranks_best_first_and_keeps_insertion_order_among_equals() {
    let mut db = Database::new(1);
    let slanted = vec![p(0, 0, 0), p(90, 20, 75), p(180, 40, 300)];
    for record in [east(200, 300), slanted, east(200, 300), east(200, 300)] {
        db.add(&record, 2);
    }
    let query = metadata_create(0, 0, 200, 0, 300);
    assert_eq!(db.find_similar(&query, 10).unwrap(), vec![0, 2, 3, 1]);
    assert_eq!(db.find_similar(&query, 2).unwrap(), vec![0, 2]);
    assert_eq!(db.find_similar(&query, 0).unwrap(), Vec::<usize>::new());
    // a record under half the distance scores 0 and is dropped
    db.add(&east(40, 300), 3);
    assert_eq!(db.find_similar(&query, 10).unwrap(), vec![0, 2, 3, 1]);
}

#[test]
fn find_similar_throws_a_negative_limit_only_for_a_database_with_records() {
    let query = metadata_create(0, 0, 200, 0, 300);
    assert_eq!(
        Database::new(1).find_similar(&query, -1).unwrap(),
        Vec::<usize>::new()
    );
    let mut db = Database::new(1);
    db.add(&east(200, 300), 2);
    let error = db.find_similar(&query, -1).unwrap_err();
    assert_eq!(
        (error.class, error.message.as_deref()),
        ("java.lang.IllegalArgumentException", Some("-1"))
    );
}

#[test]
fn a_database_drops_paths_of_fewer_than_two_points_and_keeps_its_update_time() {
    let mut db = Database::new(10);
    db.add(&[p(1, 1, 1)], 20);
    db.add(&[], 30);
    assert_eq!((db.records.len(), db.last_update_time), (0, 10));
    db.add(&[p(1, 1, 1), p(2, 2, 2)], 40);
    assert_eq!((db.records.len(), db.last_update_time), (1, 40));
}

#[test]
fn the_profile_needs_twenty_records_and_three_to_a_bucket() {
    let short = |i: i64| {
        (0..5)
            .map(|k| p(k * 8, 0, i * 1000 + i64::from(k) * 25))
            .collect::<Vec<_>>()
    };
    let mut db = Database::new(1);
    for i in 0..3 {
        db.add(&short(i), 2); // 32 px, 100 ms, 5 samples: the first bucket
    }
    for _ in 3..19 {
        db.add(&[p(0, 0, 0), p(300, 0, 5)], 2); // 5 ms: under the 10 ms cut, counted but not analysed
    }
    assert_eq!(analyze_database(&db), AdaptiveProfile::default());
    db.add(&[p(0, 0, 0), p(250, 0, 400)], 3);
    db.add(&[p(0, 0, 0), p(260, 0, 400)], 3); // two in the 200-300 bucket: not enough
    let profile = analyze_database(&db);
    assert_eq!((profile.analyzed, profile.has_data()), (21, true));
    assert_eq!(
        profile.buckets,
        vec![Bucket {
            min: 0.0,
            max: 50.0,
            avg_samples: 5,
            avg_duration_ms: 100
        }]
    );
    let cfg = config(|_, _| {});
    assert_eq!(characteristic(&profile, &cfg, 10.0), (5, 100));
    assert_eq!(characteristic(&profile, &cfg, 50.0), (5, 250));
    assert_eq!(characteristic(&profile, &cfg, f64::NAN), (5, 250));
}

#[test]
fn the_generator_that_never_made_a_profile_throws_where_the_original_does() {
    // a database stamped 0, profiling on: the original's field stays null and its first use is a NullPointerException
    let (db, cfg) = (Database::new(0), config(|_, _| {}));
    let mut state = GeneratorState::new(&db, &cfg, JavaRandom::new(1));
    assert!(state.profile.is_none());
    let out = generate(&db, &mut state, &cfg, 0, 0, 200, 0, 1000);
    let error = out.points.unwrap_err();
    assert_eq!(
        (error.class, error.message),
        ("java.lang.NullPointerException", None)
    );
    assert_eq!(out.log_lines.len(), 2);
    assert_eq!(
        out.log_lines[1],
        "FALLBACK: Empty database - no trajectories available"
    );
    // with profiling off the profile is empty and the config answers
    let off = config(|ints, _| ints[ADAPTIVE] = 0);
    let mut state = GeneratorState::new(&db, &off, JavaRandom::new(1));
    assert!(
        generate(&db, &mut state, &off, 0, 0, 200, 0, 1000)
            .points
            .is_ok()
    );
}

#[test]
fn the_rapid_mode_line_rounds_half_up_on_the_shortest_digits_as_java_does() {
    let chances: [(f64, &str); 21] = [
        (0.125, "0.13"),
        (0.015, "0.02"),
        (0.005, "0.01"),
        (0.0049999, "0.00"),
        (0.995, "1.00"),
        (0.994999999999, "0.99"),
        (f64::NAN, "NaN"),
        (f64::INFINITY, "Infinity"),
        (f64::NEG_INFINITY, "-Infinity"),
        (-0.125, "-0.13"),
        (-0.0, "-0.00"),
        (0.0, "0.00"),
        (100.0, "100.00"),
        (1e-7, "0.00"),
        (1e21, "1000000000000000000000.00"),
        (0.5, "0.50"),
        (9.995, "10.00"),
        (1.005, "1.01"),
        (2.675, "2.68"),
        (123456789.125, "123456789.13"),
        (5e-324, "0.00"),
    ];
    for (chance, text) in chances {
        let cfg = config(|_, doubles| doubles[JUMP_CHANCE] = chance);
        let db = Database::new(5);
        let out = generate(
            &db,
            &mut GeneratorState::new(&db, &cfg, JavaRandom::new(1)),
            &cfg,
            0,
            0,
            200,
            0,
            1000,
        );
        assert_eq!(
            out.log_lines[0],
            format!(
                "RAPID MODE: distance=200.0, timeDelta=-1ms, adjustedMaxSamples=-1, adjustedJumpChance={text}"
            ),
            "{chance}"
        );
    }
    // the distance keeps one decimal; a square that wraps an int is NaN
    let cfg = config(|ints, _| {
        ints[MIN_DISTANCE] = 0;
        ints[MAX_JUMP] = 0;
    });
    let db = Database::new(5);
    for ((dx, dy), text) in [
        ((1, 1), "1.4"),
        ((79, -103), "129.8"),
        ((7, 24), "25.0"),
        ((40000, 40000), "NaN"),
    ] {
        let out = generate(
            &db,
            &mut GeneratorState::new(&db, &cfg, JavaRandom::new(1)),
            &cfg,
            0,
            0,
            dx,
            dy,
            1000,
        );
        assert!(
            out.log_lines[0].starts_with(&format!("RAPID MODE: distance={text},")),
            "{dx},{dy}: {}",
            out.log_lines[0]
        );
    }
}

#[test]
fn the_exports_refuse_arrays_that_do_not_add_up_in_the_order_the_seam_does() {
    let ints: Vec<i64> = vec![3, 5, 5, 250, 50, 120, 1800, 100, 200, 1, 1];
    let doubles = vec![1.5, 2.0, 0.7, 0.3, 0.15, 0.6, 0.0];
    let series = |db: Vec<i64>, calls: Vec<i64>, adds: Vec<i64>, ints: Vec<i64>| {
        generate_series(
            db,
            vec![],
            vec![],
            vec![],
            calls.clone(),
            vec![0],
            vec![0],
            vec![0],
            vec![0],
            adds,
            vec![],
            vec![],
            vec![],
            1,
            ints,
            doubles.clone(),
            "NONE".to_string(),
        )
        .unwrap()
    };
    // the counts promise two points that are not there; and each later check is only reached past the ones before it
    assert_eq!(
        series(vec![2], vec![0], vec![], ints.clone()),
        r#"{"invalidInput":"db"}"#
    );
    assert_eq!(
        series(vec![], vec![0, 0], vec![], ints.clone()),
        r#"{"invalidInput":"calls"}"#
    );
    assert_eq!(
        series(vec![], vec![0], vec![1, 1], ints.clone()),
        r#"{"invalidInput":"adds"}"#
    );
    assert_eq!(
        series(vec![], vec![0], vec![], ints[..10].to_vec()),
        r#"{"invalidInput":"config"}"#
    );
    assert_eq!(
        find_similar(
            vec![3],
            vec![1, 2],
            vec![1, 2, 3],
            vec![1, 2, 3],
            0,
            0,
            10,
            10,
            100,
            3
        ),
        Err("IllegalArgumentException: bad records".to_string())
    );
}
