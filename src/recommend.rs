// Film Recommendation Engine — Content-based movie recommender using TMDb 5000.
//
// Usage:
//   cargo run -- --movie "The Dark Knight Rises" --data-dir ../data
//   cargo run -- --id 12 --data-dir ../data
//
// Build:
//   rustc recommend.rs -o recommend

use std::collections::{HashMap, HashSet};
use std::env;
use std::fs;
use std::process;

const COLLAB_WEIGHT: f64 = 0.4;

fn main() {
    let args: Vec<String> = env::args().collect();
    let mut movie = String::new();
    let mut id: i32 = -1;
    let mut no_dedup = false;
    let mut data_dir = "dataset".to_string();

    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--movie" if i + 1 < args.len() => { i += 1; movie = args[i].clone(); }
            "--id" if i + 1 < args.len() => { i += 1; id = args[i].parse().unwrap_or(-1); }
            "--no-dedup" => no_dedup = true,
            "--data-dir" if i + 1 < args.len() => { i += 1; data_dir = args[i].clone(); }
            _ => {}
        }
        i += 1;
    }

    if movie.is_empty() && id < 0 {
        eprintln!("Error: provide --movie or --id");
        process::exit(1);
    }

    println!("Loading dataset...");
    let expanded_movies = format!("{}/movies_expanded.csv", data_dir);
    let expanded_credits = format!("{}/credits_expanded.csv", data_dir);
    let (movies_path, credits_path) = if std::path::Path::new(&expanded_movies).exists() {
        (expanded_movies, expanded_credits)
    } else {
        (format!("{}/tmdb_5000_movies.csv", data_dir), format!("{}/tmdb_5000_credits.csv", data_dir))
    };

    let movie_rows = match read_csv(&movies_path) {
        Ok(r) => r,
        Err(e) => { eprintln!("Error loading movies: {}", e); process::exit(1); }
    };
    let credit_rows = match read_csv(&credits_path) {
        Ok(r) => r,
        Err(e) => { eprintln!("Error loading credits: {}", e); process::exit(1); }
    };

    println!("Building film records...");
    let films = build_films(&movie_rows, &credit_rows);

    let factors_path = format!("{}/item_factors.csv", data_dir);
    let item_factors = load_item_factors(&factors_path);
    if !item_factors.is_empty() {
        println!("Loaded collaborative factors for {} movies", item_factors.len());
    } else {
        println!("No collaborative factors found — using content-based only");
    }

    let genome_path = format!("{}/genome_factors.csv", data_dir);
    let genome_factors = load_item_factors(&genome_path);
    if !genome_factors.is_empty() {
        println!("Loaded genome factors for {} movies", genome_factors.len());
    } else {
        println!("No genome factors found — using binary features for content");
    }

    let plot_path = format!("{}/plot_factors.csv", data_dir);
    let plot_factors = load_item_factors(&plot_path);
    if !plot_factors.is_empty() {
        println!("Loaded plot factors for {} movies", plot_factors.len());
    } else {
        println!("No plot factors found — skipping plot embedding retrieval");
    }

    println!("Computing TF-IDF keyword weights...");
    let idf = build_idf(&films);
    println!("  {} unique keywords weighted", idf.len());

    let target_idx = if !movie.is_empty() {
        let idx = find_by_title(&films, &movie);
        if idx < 0 {
            eprintln!("Error: could not find movie matching '{}'", movie);
            process::exit(1);
        }
        idx as usize
    } else {
        id as usize
    };

    let target = &films[target_idx];
    println!("\nRecommendations for: {} ({})", target.title, target.year);
    println!("{}", "=".repeat(60));

    let results = recommend(&films, target_idx, !no_dedup, &item_factors, &genome_factors, &plot_factors, &idf);
    for (i, r) in results.iter().enumerate() {
        let year_str = if r.year > 0 { r.year.to_string() } else { "?".to_string() };
        println!("  {}. {} ({}) — IMDB: {:.1}", i + 1, r.title, year_str, r.score);
    }
}

struct Film {
    tmdb_id: i32,
    title: String,
    genres: String,
    plot_keywords: String,
    director: String,
    actor1: String,
    actor2: String,
    actor3: String,
    year: i32,
    vote_average: f64,
    vote_count: i32,
}

#[derive(Clone)]
struct Candidate {
    title: String,
    year: i32,
    score: f64,
    votes: i32,
    #[allow(dead_code)]
    index: usize,
    rank_score: f64,
}

fn read_csv(path: &str) -> Result<Vec<HashMap<String, String>>, String> {
    let content = fs::read_to_string(path).map_err(|e| e.to_string())?;
    let mut lines = content.lines();
    let header_line = lines.next().ok_or("Empty CSV")?;
    let headers = parse_csv_line(header_line);

    let mut rows = Vec::new();
    for line in lines {
        if line.trim().is_empty() { continue; }
        let values = parse_csv_line(line);
        let mut row = HashMap::new();
        for (i, h) in headers.iter().enumerate() {
            if i < values.len() {
                row.insert(h.clone(), values[i].clone());
            }
        }
        rows.push(row);
    }
    Ok(rows)
}

fn parse_csv_line(line: &str) -> Vec<String> {
    let mut fields = Vec::new();
    let mut current = String::new();
    let mut in_quotes = false;
    let chars: Vec<char> = line.chars().collect();
    let mut i = 0;

    while i < chars.len() {
        let ch = chars[i];
        if in_quotes {
            if ch == '"' {
                if i + 1 < chars.len() && chars[i + 1] == '"' {
                    current.push('"');
                    i += 1;
                } else {
                    in_quotes = false;
                }
            } else {
                current.push(ch);
            }
        } else if ch == '"' {
            in_quotes = true;
        } else if ch == ',' {
            fields.push(current.clone());
            current.clear();
        } else {
            current.push(ch);
        }
        i += 1;
    }
    fields.push(current);
    fields
}

fn extract_names_from_json(json_str: &str) -> Vec<String> {
    let mut names = Vec::new();
    let trimmed = json_str.trim();
    if !trimmed.starts_with('[') { return names; }

    let mut depth = 0;
    let mut in_str = false;
    let mut escape = false;
    let mut current_key = String::new();
    let mut current_val = String::new();
    let mut reading_key = false;
    let mut reading_val = false;
    let mut found_name_key = false;
    // A `\\uXXXX` escape: how many hex digits have been read, and their value so far; and
    // the first half of a surrogate pair, waiting for its second.
    let mut hex: Option<(u32, u32)> = None;
    let mut high: Option<u32> = None;

    for ch in trimmed.chars() {
        // An escape stands for one character of the key or value being read.
        let decoded = if let Some((n, v)) = hex {
            let v = v * 16 + ch.to_digit(16).unwrap_or(0);
            if n < 3 { hex = Some((n + 1, v)); continue; }
            hex = None;
            match (high.take(), v) {
                (None, 0xD800..=0xDBFF) => { high = Some(v); continue; }
                (Some(h), 0xDC00..=0xDFFF) => {
                    char::from_u32(0x10000 + ((h - 0xD800) << 10) + (v - 0xDC00))
                }
                (_, v) => char::from_u32(v),
            }
            .unwrap_or('\u{FFFD}')
        } else if escape {
            escape = false;
            match ch {
                'u' => { hex = Some((0, 0)); continue; }
                'n' => '\n',
                't' => '\t',
                'r' => '\r',
                'b' => '\u{8}',
                'f' => '\u{c}',
                other => other,
            }
        } else {
            if ch == '\\' && in_str { escape = true; continue; }
            '\0'
        };
        if decoded != '\0' {
            if reading_key { current_key.push(decoded); }
            else if reading_val { current_val.push(decoded); }
            continue;
        }

        if ch == '"' && !escape {
            if !in_str {
                in_str = true;
                if reading_key || reading_val { /* continue */ }
            } else {
                in_str = false;
                if reading_key {
                    reading_key = false;
                    found_name_key = current_key == "name";
                    current_key.clear();
                } else if reading_val && found_name_key {
                    names.push(current_val.clone());
                    current_val.clear();
                    reading_val = false;
                    found_name_key = false;
                } else {
                    current_val.clear();
                    reading_val = false;
                }
            }
            continue;
        }

        if in_str {
            if reading_key { current_key.push(ch); }
            else if reading_val { current_val.push(ch); }
            continue;
        }

        match ch {
            '{' => { depth += 1; }
            // A value that isn't a string (`"id": 28`) never reaches a closing quote, so the
            // end of the pair is what says the value is over.
            '}' => { depth -= 1; found_name_key = false; reading_val = false; }
            ':' if depth > 0 => { reading_val = true; }
            ',' if depth > 0 => { found_name_key = false; reading_val = false; }
            _ => {}
        }

        if ch == '"' || (depth > 0 && !in_str && (ch == '{' || ch == ',')) {
            if !reading_val { reading_key = true; }
        }
    }
    names
}

fn pipe_names(json_str: &str) -> String {
    extract_names_from_json(json_str).join("|")
}

fn get_director(json_str: &str) -> String {
    let trimmed = json_str.trim();
    if !trimmed.starts_with('[') { return String::new(); }

    let mut in_str = false;
    let mut escape = false;
    let mut depth = 0;
    let mut objects: Vec<String> = Vec::new();
    let mut current_obj = String::new();

    for ch in trimmed.chars() {
        if escape { escape = false; current_obj.push(ch); continue; }
        if ch == '\\' { escape = true; current_obj.push(ch); continue; }
        if ch == '"' { in_str = !in_str; current_obj.push(ch); continue; }
        if in_str { current_obj.push(ch); continue; }

        match ch {
            '{' => { depth += 1; current_obj.push(ch); }
            '}' => {
                depth -= 1;
                current_obj.push(ch);
                if depth == 0 {
                    objects.push(current_obj.clone());
                    current_obj.clear();
                }
            }
            _ => { if depth > 0 { current_obj.push(ch); } }
        }
    }

    for obj in &objects {
        if obj.contains("\"job\"") && obj.contains("\"Director\"") {
            let names = extract_names_from_json(&format!("[{}]", obj));
            if let Some(name) = names.first() {
                return name.clone();
            }
        }
    }
    String::new()
}

fn get_cast_member(json_str: &str, index: usize) -> String {
    let names = extract_names_from_json(json_str);
    names.get(index).cloned().unwrap_or_default()
}

fn build_films(movies: &[HashMap<String, String>], credits: &[HashMap<String, String>]) -> Vec<Film> {
    let mut films = Vec::with_capacity(movies.len());
    for (i, m) in movies.iter().enumerate() {
        let year = m.get("release_date")
            .and_then(|rd| if rd.len() >= 4 { rd[..4].parse().ok() } else { None })
            .unwrap_or(0);
        let va = m.get("vote_average").and_then(|v| v.parse().ok()).unwrap_or(0.0);
        let vc = m.get("vote_count").and_then(|v| v.parse().ok()).unwrap_or(0);

        let empty = HashMap::new();
        let c = credits.get(i).unwrap_or(&empty);

        films.push(Film {
            tmdb_id: m.get("id").and_then(|v| v.parse().ok()).unwrap_or(0),
            title: m.get("title").cloned().unwrap_or_default(),
            genres: pipe_names(m.get("genres").unwrap_or(&"[]".to_string())),
            plot_keywords: pipe_names(m.get("keywords").unwrap_or(&"[]".to_string())),
            director: get_director(c.get("crew").unwrap_or(&"[]".to_string())),
            actor1: get_cast_member(c.get("cast").unwrap_or(&"[]".to_string()), 0),
            actor2: get_cast_member(c.get("cast").unwrap_or(&"[]".to_string()), 1),
            actor3: get_cast_member(c.get("cast").unwrap_or(&"[]".to_string()), 2),
            year,
            vote_average: va,
            vote_count: vc,
        });
    }
    films
}

fn get_features(film: &Film) -> Vec<String> {
    let mut features = Vec::new();
    if !film.director.is_empty() { features.push(film.director.clone()); }
    for a in [&film.actor1, &film.actor2, &film.actor3] {
        if !a.is_empty() { features.push(a.clone()); }
    }
    if !film.plot_keywords.is_empty() {
        for kw in film.plot_keywords.split('|') {
            if !kw.is_empty() { features.push(kw.to_string()); }
        }
    }
    if !film.genres.is_empty() {
        for g in film.genres.split('|') {
            if !g.is_empty() { features.push(g.to_string()); }
        }
    }
    features
}

fn build_idf(films: &[Film]) -> HashMap<String, f64> {
    let n_docs = films.len() as f64;
    let mut doc_freq: HashMap<String, usize> = HashMap::new();
    for f in films {
        if f.plot_keywords.is_empty() { continue; }
        let mut seen = HashSet::new();
        for kw in f.plot_keywords.split('|') {
            if !kw.is_empty() && seen.insert(kw.to_string()) {
                *doc_freq.entry(kw.to_string()).or_insert(0) += 1;
            }
        }
    }
    let mut idf = HashMap::new();
    for (token, df) in &doc_freq {
        idf.insert(token.clone(), (n_docs / *df as f64).ln());
    }
    idf
}

fn euclidean(a: &[f64], b: &[f64]) -> f64 {
    let sum: f64 = a.iter().zip(b.iter()).map(|(x, y)| {
        let d = x - y;
        d * d
    }).sum();
    sum.sqrt()
}

fn find_neighbors(films: &[Film], target_idx: usize, n: usize,
                  idf: &HashMap<String, f64>) -> Vec<usize> {
    let target_features = get_features(&films[target_idx]);
    let mut all_genres = HashSet::new();
    for f in films {
        if !f.genres.is_empty() {
            for g in f.genres.split('|') { all_genres.insert(g.to_string()); }
        }
    }

    let mut feature_set: HashSet<String> = target_features.iter().cloned().collect();
    feature_set.extend(all_genres);
    let feature_list: Vec<String> = feature_set.into_iter().collect();

    let keywords: HashSet<&String> = idf.keys().collect();

    let vectors: Vec<Vec<f64>> = films.iter().map(|film| {
        let film_feats: HashSet<String> = get_features(film).into_iter().collect();
        feature_list.iter().map(|f| {
            if !film_feats.contains(f) {
                0.0
            } else if keywords.contains(f) {
                *idf.get(f).unwrap_or(&1.0)
            } else {
                1.0
            }
        }).collect()
    }).collect();

    let target_vec = &vectors[target_idx];
    let mut dists: Vec<(usize, f64)> = vectors.iter().enumerate()
        .map(|(i, v)| (i, euclidean(target_vec, v)))
        .collect();
    dists.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap());

    dists.iter().take(n).map(|(idx, _)| *idx).collect()
}

fn find_plot_neighbors(films: &[Film], target_idx: usize,
                       plot_factors: &HashMap<i32, Vec<f64>>, n: usize) -> Vec<usize> {
    let target_tmdb = films[target_idx].tmdb_id;
    let target_vec = match plot_factors.get(&target_tmdb) {
        Some(v) => v,
        None => return Vec::new(),
    };

    let mut sims: Vec<(usize, f64)> = Vec::new();
    for (i, film) in films.iter().enumerate() {
        if i == target_idx { continue; }
        if let Some(vec) = plot_factors.get(&film.tmdb_id) {
            let dot: f64 = target_vec.iter().zip(vec.iter()).map(|(a, b)| a * b).sum();
            if dot > 0.0 { sims.push((i, dot)); }
        }
    }
    sims.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap());
    sims.iter().take(n).map(|(idx, _)| *idx).collect()
}

fn find_genome_neighbors(films: &[Film], target_idx: usize,
                         genome_factors: &HashMap<i32, Vec<f64>>, n: usize) -> Vec<usize> {
    let target_tmdb = films[target_idx].tmdb_id;
    let target_vec = match genome_factors.get(&target_tmdb) {
        Some(v) => v,
        None => return Vec::new(),
    };

    let mut sims: Vec<(usize, f64)> = Vec::new();
    for (i, film) in films.iter().enumerate() {
        if i == target_idx { continue; }
        if let Some(vec) = genome_factors.get(&film.tmdb_id) {
            let dot: f64 = target_vec.iter().zip(vec.iter()).map(|(a, b)| a * b).sum();
            if dot > 0.0 { sims.push((i, dot)); }
        }
    }
    sims.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap());
    sims.iter().take(n).map(|(idx, _)| *idx).collect()
}

fn find_collab_neighbors(films: &[Film], target_idx: usize,
                         item_factors: &HashMap<i32, Vec<f64>>, n: usize) -> Vec<usize> {
    let target_tmdb = films[target_idx].tmdb_id;
    let target_vec = match item_factors.get(&target_tmdb) {
        Some(v) => v,
        None => return Vec::new(),
    };

    let mut sims: Vec<(usize, f64)> = Vec::new();
    for (i, film) in films.iter().enumerate() {
        if i == target_idx { continue; }
        if let Some(vec) = item_factors.get(&film.tmdb_id) {
            let dot: f64 = target_vec.iter().zip(vec.iter()).map(|(a, b)| a * b).sum();
            if dot > 0.0 { sims.push((i, dot)); }
        }
    }
    sims.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap());
    sims.iter().take(n).map(|(idx, _)| *idx).collect()
}

fn load_item_factors(path: &str) -> HashMap<i32, Vec<f64>> {
    let mut factors = HashMap::new();
    let content = match fs::read_to_string(path) {
        Ok(c) => c,
        Err(_) => return factors,
    };
    let mut lines = content.lines();
    lines.next(); // skip header
    for line in lines {
        let fields: Vec<&str> = line.split(',').collect();
        if fields.len() < 2 { continue; }
        let tmdb_id: i32 = match fields[0].parse() { Ok(v) => v, Err(_) => continue };
        let vec: Vec<f64> = fields[1..].iter()
            .filter_map(|s| s.parse().ok())
            .collect();
        factors.insert(tmdb_id, vec);
    }
    factors
}

fn collab_similarity(factors: &HashMap<i32, Vec<f64>>, id_a: i32, id_b: i32) -> f64 {
    let va = match factors.get(&id_a) { Some(v) => v, None => return 0.0 };
    let vb = match factors.get(&id_b) { Some(v) => v, None => return 0.0 };
    let dot: f64 = va.iter().zip(vb.iter()).map(|(a, b)| a * b).sum();
    dot.max(0.0)
}

fn gaussian(x: f64, y: f64, sigma: f64) -> f64 {
    if sigma == 0.0 { return 0.0; }
    (-(x - y).powi(2) / (2.0 * sigma * sigma)).exp()
}

fn levenshtein(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let la = a.len();
    let lb = b.len();
    let mut d = vec![vec![0usize; lb + 1]; la + 1];
    for i in 0..=la { d[i][0] = i; }
    for j in 0..=lb { d[0][j] = j; }
    for i in 1..=la {
        for j in 1..=lb {
            let cost = if a[i - 1] == b[j - 1] { 0 } else { 1 };
            d[i][j] = (d[i - 1][j] + 1).min(d[i][j - 1] + 1).min(d[i - 1][j - 1] + cost);
        }
    }
    d[la][lb]
}

fn fuzzy_ratio(a: &str, b: &str) -> i32 {
    let al = a.to_lowercase();
    let bl = b.to_lowercase();
    let max_len = al.len().max(bl.len());
    if max_len == 0 { return 100; }
    let dist = levenshtein(&al, &bl);
    ((max_len - dist) as f64 / max_len as f64 * 100.0) as i32
}

fn is_sequel(t1: &str, t2: &str) -> bool {
    fuzzy_ratio(t1, t2) > 50
}

fn recommend(films: &[Film], target_idx: usize, dedup_sequels: bool,
             item_factors: &HashMap<i32, Vec<f64>>,
             genome_factors: &HashMap<i32, Vec<f64>>,
             plot_factors: &HashMap<i32, Vec<f64>>,
             idf: &HashMap<String, f64>) -> Vec<Candidate> {
    let target_tmdb = films[target_idx].tmdb_id;

    // Stage 1: retrieve candidates from all four sources
    let mut merged: HashSet<usize> = HashSet::new();
    for idx in find_neighbors(films, target_idx, 31, idf) {
        merged.insert(idx);
    }
    for idx in find_collab_neighbors(films, target_idx, item_factors, 31) {
        merged.insert(idx);
    }
    for idx in find_genome_neighbors(films, target_idx, genome_factors, 31) {
        merged.insert(idx);
    }
    for idx in find_plot_neighbors(films, target_idx, plot_factors, 31) {
        merged.insert(idx);
    }
    merged.remove(&target_idx);

    // Stage 2: score the merged pool
    let mut max_votes = 0;
    let mut candidates: Vec<Candidate> = Vec::new();
    for &idx in &merged {
        let f = &films[idx];
        if f.vote_count > max_votes { max_votes = f.vote_count; }
        candidates.push(Candidate {
            title: f.title.clone(),
            year: f.year,
            score: f.vote_average,
            votes: f.vote_count,
            index: idx,
            rank_score: 0.0,
        });
    }

    let main_title = &films[target_idx].title;
    let main_year = films[target_idx].year as f64;

    for c in candidates.iter_mut() {
        if is_sequel(main_title, &c.title) {
            c.rank_score = 0.0;
            continue;
        }
        let fact1 = if main_year > 0.0 && c.year > 0 {
            gaussian(main_year, c.year as f64, 20.0)
        } else { 1.0 };
        let fact2 = if max_votes > 0 {
            gaussian(c.votes as f64, max_votes as f64, max_votes as f64)
        } else { 0.0 };
        let content_score = c.score * c.score * fact1 * fact2;
        let csim = collab_similarity(item_factors, target_tmdb, films[c.index].tmdb_id);
        let collab_score = csim * fact1 * fact2;
        c.rank_score = (1.0 - COLLAB_WEIGHT) * content_score + COLLAB_WEIGHT * collab_score;
    }

    candidates.sort_by(|a, b| b.rank_score.partial_cmp(&a.rank_score).unwrap());

    let mut selected: Vec<Candidate> = Vec::new();
    for c in &candidates {
        if selected.len() >= 5 { break; }
        let dominated = selected.iter().any(|s| s.title == c.title || is_sequel(&c.title, &s.title));
        if !dominated { selected.push(c.clone()); }
    }

    if dedup_sequels {
        let mut remove: HashSet<String> = HashSet::new();
        for i in 0..selected.len() {
            for j in (i + 1)..selected.len() {
                if is_sequel(&selected[i].title, &selected[j].title) {
                    let drop = if selected[i].year < selected[j].year {
                        &selected[j].title
                    } else {
                        &selected[i].title
                    };
                    remove.insert(drop.clone());
                }
            }
        }
        selected.retain(|s| !remove.contains(&s.title));

        for c in &candidates {
            if selected.len() >= 5 { break; }
            let dominated = selected.iter().any(|s| s.title == c.title || is_sequel(&c.title, &s.title));
            if !dominated { selected.push(c.clone()); }
        }
    }

    selected.truncate(5);
    selected
}

fn find_by_title(films: &[Film], query: &str) -> i32 {
    let q = query.trim().to_lowercase();
    for (i, f) in films.iter().enumerate() {
        if f.title.trim().to_lowercase() == q { return i as i32; }
    }
    let mut best_idx: i32 = -1;
    let mut best_score = 0;
    for (i, f) in films.iter().enumerate() {
        let score = fuzzy_ratio(&q, &f.title.to_lowercase());
        if score > best_score { best_score = score; best_idx = i as i32; }
    }
    if best_score >= 60 { best_idx } else { -1 }
}
