//! Sorts the liked songs into broad groups (Metal, Classics, Evening Jazz…) from what YouTube Music
//! itself suggests, so songs without proper genre tags still land in the right place. Same method as
//! the phone app's Groups.kt:
//! - songs by a group's example artists start in that group;
//! - every other song is placed by its YouTube Music radio (60%: which groups the songs and artists
//!   YouTube would play next belong to) and its artist's "Fans might also like" row (40%: groups
//!   spread from the example artists to related ones), with a small lean towards Classics for songs
//!   released 1975–1999;
//! - a song that fits a second group about as well goes in both.

use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

/// One song in a YouTube Music radio list, with its artists (name, channel id).
#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct RadioItem {
    pub video_id: String,
    pub artists: Vec<(String, String)>,
}

/// A song's radio from YouTube Music, plus the song's own artists and release year.
#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct RadioInfo {
    pub video_id: String,
    pub artists: Vec<(String, String)>,
    pub year: Option<i32>,
    pub items: Vec<RadioItem>,
}

/// One auto group: its name and the example artists it starts from.
pub struct SongGroup {
    pub name: &'static str,
    pub examples: &'static [&'static str],
}

/// The groups in Severity order: 1 is the wildest (Metal), the last the calmest (Sleep & Ambient). When a group
/// has played through with "Only my songs", the next (calmer) group follows.
pub const DEFAULTS: &[SongGroup] = &[
    SongGroup { name: "Metal", examples: &["Devin Townsend", "Devin Townsend Project", "Katatonia", "Dream Theater", "Opeth", "Soen",
        "Nightwish", "Within Temptation", "Haken", "Epica", "Delain", "Xandria", "Stratovarius", "Amaranthe", "Battle Beast", "Leprous",
        "Swallow the Sun", "Ozzy Osbourne"] },
    SongGroup { name: "Rock", examples: &["Soundgarden", "Pearl Jam", "Nirvana", "Evanescence", "Alter Bridge", "Creed", "Muse",
        "Lifehouse", "Nickelback", "Incubus", "3 Doors Down", "Lenny Kravitz", "Foo Fighters", "Linkin Park", "Red Hot Chili Peppers"] },
    SongGroup { name: "Hip-Hop & Rap", examples: &["Eminem", "Drake", "Kendrick Lamar", "Jay-Z", "50 Cent", "Snoop Dogg", "Kanye West",
        "Travis Scott", "Nelly", "Lil Wayne", "2Pac", "The Notorious B.I.G.", "Nas", "J. Cole", "Macklemore", "Dr. Dre", "Nicki Minaj",
        "M.C. Hammer", "The Black Eyed Peas", "Akon", "Timbaland", "LMFAO", "Flo Rida", "K'NAAN"] },
    SongGroup { name: "Pop", examples: &["Ariana Grande", "Taylor Swift", "Bruno Mars", "Dua Lipa", "Ed Sheeran", "Katy Perry",
        "Harry Styles", "Lady Gaga", "Charlie Puth", "Imagine Dragons", "One Direction", "Maroon 5", "Sabrina Carpenter",
        "Michael Jackson", "Madonna", "Dido", "Sarah McLachlan", "Sinéad O'Connor"] },
    SongGroup { name: "K-Pop", examples: &["BTS", "BLACKPINK", "TWICE", "Stray Kids", "SEVENTEEN", "NewJeans", "EXO", "Red Velvet", "IVE",
        "aespa", "ITZY", "BIGBANG", "Jung Kook", "PSY", "LE SSERAFIM"] },
    SongGroup { name: "Dance", examples: &["Armin van Buuren", "Tiësto", "Alan Walker", "Swedish House Mafia", "David Guetta",
        "Sam Feldt", "Dr. Alban", "Steve Aoki", "Schiller", "Bryan Kearney", "Protoculture", "Alok"] },
    SongGroup { name: "Latin", examples: &["Shakira", "Bad Bunny", "J Balvin", "Daddy Yankee", "Luis Fonsi", "Enrique Iglesias",
        "Ricky Martin", "Marc Anthony", "Romeo Santos", "Karol G", "Ozuna", "Maluma", "Anitta", "Rosalía", "Gloria Estefan", "Juanes",
        "Carlos Vives", "Pitbull"] },
    SongGroup { name: "Indie & Alternative", examples: &["Coldplay", "Radiohead", "Keane", "The Killers", "Arctic Monkeys",
        "Florence + The Machine", "The Cardigans", "The Verve", "Snow Patrol", "Kings of Leon", "Bastille", "Tame Impala", "The Strokes",
        "Vampire Weekend", "Placebo"] },
    SongGroup { name: "R&B & Soul", examples: &["Alicia Keys", "Beyoncé", "Usher", "John Legend", "Marvin Gaye", "Aretha Franklin",
        "Bill Withers", "Stevie Wonder", "The Weeknd", "SZA", "Toni Braxton", "Mary J. Blige", "Ne-Yo", "Luther Vandross", "Al Green",
        "Otis Redding", "James Brown"] },
    SongGroup { name: "Barbeque", examples: &["Don Williams", "Kenny Rogers", "Dolly Parton", "Alan Jackson", "Vince Gill", "John Denver",
        "Jimmy Buffett", "Smokie", "Lynyrd Skynyrd", "Uncle Kracker", "UB40", "Kool & The Gang", "Bob Marley & The Wailers", "Shaggy"] },
    SongGroup { name: "Country", examples: &["Garth Brooks", "Luke Combs", "Carrie Underwood", "Shania Twain", "Johnny Cash",
        "Willie Nelson", "Chris Stapleton", "Morgan Wallen", "Blake Shelton", "Tim McGraw", "Keith Urban", "Brad Paisley", "George Strait",
        "Zach Bryan", "Reba McEntire"] },
    SongGroup { name: "Reggae & Island", examples: &["Peter Tosh", "Jimmy Cliff", "Sean Paul", "Damian Marley", "Ziggy Marley",
        "Toots & The Maytals", "Inner Circle", "Steel Pulse", "Burning Spear", "Rebelution", "SOJA", "Iration", "Dennis Brown",
        "Gregory Isaacs"] },
    SongGroup { name: "Bollywood", examples: &["Arijit Singh", "Shreya Ghoshal", "A.R. Rahman", "Lata Mangeshkar", "Kishore Kumar",
        "Sonu Nigam", "Neha Kakkar", "Atif Aslam", "Pritam", "Udit Narayan", "Alka Yagnik", "Vishal-Shekhar", "Shankar-Ehsaan-Loy",
        "Jubin Nautiyal"] },
    SongGroup { name: "Afrikaans", examples: &["Koos Du Plessis", "Johannes Kerkorrel", "Laurika Rauch", "Anneli Van Rooyen",
        "Mel Botes", "Strahan", "KernHart", "Tol & Tol", "Bright Blue", "Mango Groove"] },
    SongGroup { name: "French", examples: &["Édith Piaf", "Stromae", "Charles Aznavour", "Zaz", "Indila", "Christophe Maé", "Jacques Brel",
        "Serge Gainsbourg", "Mylène Farmer", "Joe Dassin", "Patricia Kaas", "Vianney", "Angèle", "Kendji Girac", "Francis Cabrel"] },
    SongGroup { name: "Classics", examples: &["Eric Clapton", "Dire Straits", "Mark Knopfler", "Sting", "Queen", "Neil Young",
        "The Police", "Chris Rea", "Bon Jovi", "Tears For Fears", "Crowded House", "Journey", "Boston", "Supertramp", "Foreigner",
        "Def Leppard", "Chicago", "Christopher Cross"] },
    SongGroup { name: "Kids & Family", examples: &["Cocomelon", "Super Simple Songs", "Pinkfong", "The Wiggles", "Raffi",
        "Little Baby Bum", "KIDZ BOP Kids", "Laurie Berkner", "Sesame Street", "Barney", "Kids Learning Tube", "The Kiboomers"] },
    // Christmas songs are found by their titles (see title_mood); the mood shows in December only.
    SongGroup { name: "Christmas", examples: &[] },
    SongGroup { name: "Worship", examples: &["Leeland", "Tasha Layton", "Elevation Worship", "Bethel Music", "Chris Tomlin",
        "Phil Wickham", "Brandon Lake", "Elle Limebear", "Will Reagan", "Chris Renzema", "CityAlight", "MercyMe", "Newsboys",
        "Maverick City Music", "Lauren Daigle"] },
    SongGroup { name: "Folk & Acoustic", examples: &["Cat Stevens", "Simon & Garfunkel", "Bob Dylan", "Joni Mitchell", "Mumford & Sons",
        "The Lumineers", "Jack Johnson", "Iron & Wine", "Damien Rice", "Passenger", "Of Monsters and Men", "Fleet Foxes", "Nick Drake",
        "James Taylor", "Shawn Phillips", "Art Garfunkel", "Yusuf / Cat Stevens"] },
    SongGroup { name: "Love Songs", examples: &["Céline Dion", "Whitney Houston", "Lionel Richie", "Leona Lewis", "Westlife",
        "Boyz II Men", "Richard Marx", "Mariah Carey", "Michael Bolton", "Ronan Keating", "Calum Scott", "James Blunt", "Chris Isaak",
        "Bryan Adams"] },
    SongGroup { name: "Evening Jazz", examples: &["Katie Melua", "Eva Cassidy", "Norah Jones", "Diana Krall", "Catherine Russell",
        "Lisa Ekdahl", "Michael Bublé", "Nat King Cole", "Dean Martin"] },
    SongGroup { name: "Lo-fi & Focus", examples: &["Lofi Girl", "ChilledCow", "Chillhop Music", "Nujabes", "Jinsang", "Idealism", "Kupla",
        "Philanthrope", "Tomppabeats", "Lofi Fruits Music", "Chillhop Raccoon"] },
    SongGroup { name: "Classical", examples: &["Vangelis", "Enya", "Sarah Brightman", "London Symphony Orchestra", "Zbigniew Preisner",
        "Hans Zimmer", "Gregorian", "Thomas Bergersen", "Secret Garden", "Ennio Morricone", "Maire Brennan", "Libera", "Gabriel Yared",
        "Alan Silvestri", "Maurice Jarre", "Howard Shore"] },
    SongGroup { name: "Sleep & Ambient", examples: &["Brian Eno", "Marconi Union", "Max Richter", "Ólafur Arnalds", "Hammock",
        "Stars of the Lid", "Liquid Mind", "Steven Halpern", "Deuter", "Kitaro", "Jon Hopkins", "Nils Frahm"] },
];

/// A group's Severity: 1 for the wildest group, counting up to the calmest (None: not a group).
pub fn severity(name: &str) -> Option<usize> {
    DEFAULTS.iter().position(|g| g.name == name).map(|i| i + 1)
}

/// True if the mood is shown today (Christmas only in December).
pub fn in_season(name: &str) -> bool {
    use chrono::Datelike;
    name != "Christmas" || chrono::Local::now().month() == 12
}

static CHRISTMAS: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
    regex::Regex::new(
        r"(?i)christmas|xmas|santa claus|jingle bell|silent night|holy night|rudolph|sleigh ride|mistletoe|feliz navidad|little drummer|hark the herald|joy to the world|deck the hall|away in a manger|o come all ye|let it snow|winter wonderland|the first noel|o christmas tree|frosty the snowman|we three kings",
    )
    .unwrap()
});

/// A mood the song's title alone tells: Christmas songs, Korean titles (K-Pop), Hindi titles (Bollywood).
/// A Christmas song goes only in Christmas, so it never plays in the other moods.
pub fn title_mood(title: &str) -> Option<&'static str> {
    if CHRISTMAS.is_match(title) {
        Some("Christmas")
    } else if title.chars().any(|c| ('\u{AC00}'..='\u{D7AF}').contains(&c)) {
        Some("K-Pop")
    } else if title.chars().any(|c| ('\u{0900}'..='\u{097F}').contains(&c)) {
        Some("Bollywood")
    } else {
        None
    }
}

/// A liked song, with what YouTube Music said about it (None = not looked up yet).
pub struct Song<'a> {
    pub id: String,
    pub title: String,
    pub artist: String,
    pub radio: Option<&'a RadioInfo>,
}

/// Lower case letters and digits only, accents dropped ("Tiësto" → "tiesto").
pub fn norm(s: &str) -> String {
    let mut out = String::new();
    for c in s.to_lowercase().chars() {
        let c = match c {
            'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' => 'a',
            'ç' => 'c',
            'è' | 'é' | 'ê' | 'ë' => 'e',
            'ì' | 'í' | 'î' | 'ï' => 'i',
            'ñ' => 'n',
            'ò' | 'ó' | 'ô' | 'õ' | 'ö' => 'o',
            'ù' | 'ú' | 'û' | 'ü' => 'u',
            'ý' | 'ÿ' => 'y',
            c => c,
        };
        if c.is_ascii_alphanumeric() {
            out.push(c);
        }
    }
    out
}

fn split_artists(s: &str) -> Vec<String> {
    let re = regex::Regex::new(r",|&| feat\.? | x ").unwrap();
    re.split(s).map(|p| p.trim().to_string()).filter(|p| !p.is_empty()).collect()
}

fn keys(arts: &[(String, String)]) -> HashSet<String> {
    arts.iter().map(|(n, i)| if i.is_empty() { norm(n) } else { i.clone() }).collect()
}

/// Scores per group, in the order they were first added (so ties always go the same way).
#[derive(Clone, Default)]
struct Counter(Vec<(String, f64)>);

impl Counter {
    fn add(&mut self, g: &str, v: f64) {
        match self.0.iter_mut().find(|(k, _)| k == g) {
            Some(e) => e.1 += v,
            None => self.0.push((g.to_string(), v)),
        }
    }
    fn get(&self, g: &str) -> f64 {
        self.0.iter().find(|(k, _)| k == g).map(|e| e.1).unwrap_or(0.0)
    }
    fn total(&self) -> f64 {
        self.0.iter().map(|e| e.1).sum()
    }
    /// The highest score (the first one on a tie).
    fn top(&self) -> Option<(String, f64)> {
        let mut best: Option<&(String, f64)> = None;
        for e in &self.0 {
            if best.is_none_or(|b| e.1 > b.1) {
                best = Some(e);
            }
        }
        best.cloned()
    }
}

/// Group name → song ids, for songs. related is each artist id's "Fans might also like" list.
pub fn sort(songs: &[Song], related: &HashMap<String, Vec<(String, String)>>) -> Vec<(String, Vec<String>)> {
    let mut seed: HashMap<String, &str> = HashMap::new();
    for g in DEFAULTS {
        for a in g.examples {
            seed.insert(norm(a), g.name);
        }
    }
    struct S {
        id: String,
        artists: Vec<(String, String)>,
        year: Option<i32>,
        vid: Option<String>,
        radio: Vec<RadioItem>,
        starter: Option<String>,
    }
    let list: Vec<S> = songs
        .iter()
        .map(|s| {
            let arts = match s.radio {
                Some(r) if !r.artists.is_empty() => r.artists.clone(),
                _ => split_artists(&s.artist).into_iter().map(|a| (a, String::new())).collect(),
            };
            let starter = title_mood(&s.title)
                .or_else(|| arts.iter().find_map(|(n, _)| seed.get(&norm(n)).copied()))
                .or_else(|| split_artists(&s.artist).iter().find_map(|a| seed.get(&norm(a)).copied()))
                .map(|g| g.to_string());
            S {
                id: s.id.clone(),
                artists: arts,
                year: s.radio.and_then(|r| r.year),
                vid: s.radio.map(|r| r.video_id.clone()),
                radio: s.radio.map(|r| r.items.clone()).unwrap_or_default(),
                starter,
            }
        })
        .collect();
    let by_vid: HashMap<&str, usize> = list.iter().enumerate().filter_map(|(i, s)| s.vid.as_deref().map(|v| (v, i))).collect();
    let mut radio_in: HashMap<&str, Vec<usize>> = HashMap::new();
    for (i, s) in list.iter().enumerate() {
        for it in &s.radio {
            if by_vid.contains_key(it.video_id.as_str()) {
                radio_in.entry(it.video_id.as_str()).or_default().push(i);
            }
        }
    }

    // "Fans might also like": spread the groups from the example artists over the artist map (both ways).
    let mut graph: HashMap<String, HashSet<String>> = HashMap::new();
    let mut names: HashMap<String, String> = HashMap::new();
    for s in &list {
        for (n, i) in &s.artists {
            if !i.is_empty() {
                names.insert(i.clone(), n.clone());
            }
        }
    }
    for (a, rel) in related {
        for (n, i) in rel {
            names.entry(i.clone()).or_insert_with(|| n.clone());
            graph.entry(a.clone()).or_default().insert(i.clone());
            graph.entry(i.clone()).or_default().insert(a.clone());
        }
    }
    let mut art_lab: HashMap<String, Counter> = HashMap::new();
    for (i, n) in &names {
        if let Some(g) = seed.get(&norm(n)) {
            let mut c = Counter::default();
            c.add(g, 3.0);
            art_lab.insert(i.clone(), c);
        }
    }
    for _ in 0..3 {
        let mut next: Vec<(String, Counter)> = vec![];
        for (a, near) in &graph {
            if art_lab.get(a).is_some_and(|c| c.0.iter().any(|e| e.1 >= 3.0)) {
                continue;
            }
            let mut c = Counter::default();
            for b in near {
                if let Some((g, v)) = art_lab.get(b).and_then(Counter::top) {
                    c.add(&g, if v >= 3.0 { 1.0 } else { 0.5 });
                }
            }
            if !c.0.is_empty() {
                next.push((a.clone(), c));
            }
        }
        art_lab.extend(next);
    }

    let starters: HashMap<usize, String> = list.iter().enumerate().filter_map(|(i, s)| s.starter.clone().map(|g| (i, g))).collect();
    let mut label = starters.clone();
    let mut result: HashMap<usize, (Option<String>, Option<String>)> = HashMap::new();
    let has_classics = DEFAULTS.iter().any(|g| g.name == "Classics");
    for _ in 0..4 {
        let mut art_group: HashMap<String, Counter> = HashMap::new();
        for (i, s) in list.iter().enumerate() {
            if let Some(g) = label.get(&i) {
                for k in keys(&s.artists) {
                    art_group.entry(k).or_default().add(g, 1.0);
                }
            }
        }
        let mut fresh: HashMap<usize, String> = HashMap::new();
        for (i, s) in list.iter().enumerate() {
            if s.starter.is_some() {
                continue;
            }
            let own = keys(&s.artists);
            // YouTube radio, skipping the song's own artist (it would only echo an earlier guess).
            let mut a = Counter::default();
            for (pos, item) in s.radio.iter().enumerate() {
                let w = if pos < 25 { 1.0 } else { 0.5 };
                if keys(&item.artists).iter().any(|k| own.contains(k)) {
                    continue;
                }
                if let Some(g) = by_vid.get(item.video_id.as_str()).and_then(|j| label.get(j)) {
                    a.add(g, 2.0 * w);
                }
                for (n, id) in &item.artists {
                    if let Some(g) = seed.get(&norm(n)) {
                        a.add(g, w);
                    } else if let Some((g, _)) = art_group.get(&if id.is_empty() { norm(n) } else { id.clone() }).and_then(Counter::top) {
                        a.add(&g, 0.5 * w);
                    }
                }
            }
            if let Some(others) = s.vid.as_deref().and_then(|v| radio_in.get(v)) {
                for &o in others {
                    if let Some(g) = label.get(&o) {
                        if !keys(&list[o].artists).iter().any(|k| own.contains(k)) {
                            a.add(g, 1.0);
                        }
                    }
                }
            }
            // Fans also like.
            let mut b = Counter::default();
            for (_, id) in &s.artists {
                if let Some(c) = art_lab.get(id) {
                    for (g, v) in &c.0 {
                        b.add(g, *v);
                    }
                }
            }
            // Combined.
            let ta = if a.total() > 0.0 { a.total() } else { 1.0 };
            let tb = if b.total() > 0.0 { b.total() } else { 1.0 };
            let mut c = Counter::default();
            for g in DEFAULTS {
                c.add(g.name, 10.0 * (0.6 * a.get(g.name) / ta + 0.4 * b.get(g.name) / tb));
            }
            if has_classics && s.year.is_some_and(|y| (1975..=1999).contains(&y)) {
                c.add("Classics", 0.8);
            }
            // Best group, and a close second.
            let mut pick = (None, None);
            if c.total() > 0.0 {
                let mut ranked = c.0.clone();
                ranked.sort_by(|x, y| y.1.partial_cmp(&x.1).unwrap_or(std::cmp::Ordering::Equal));
                if ranked[0].1 >= 1.5 {
                    let second = ranked.get(1).filter(|r| r.1 >= 0.6 * ranked[0].1).map(|r| r.0.clone());
                    pick = (Some(ranked[0].0.clone()), second);
                }
            }
            if let Some(g) = &pick.0 {
                fresh.insert(i, g.clone());
            }
            result.insert(i, pick);
        }
        label = starters.clone();
        label.extend(fresh);
    }

    let mut out: Vec<(String, Vec<String>)> = DEFAULTS.iter().map(|g| (g.name.to_string(), vec![])).collect();
    let mut put = |g: &str, id: &str| {
        if let Some(e) = out.iter_mut().find(|e| e.0 == g) {
            e.1.push(id.to_string());
        }
    };
    for (i, s) in list.iter().enumerate() {
        if let Some(g) = &s.starter {
            put(g, &s.id);
        } else if let Some((best, second)) = result.get(&i) {
            for g in [best, second].into_iter().flatten() {
                put(g, &s.id);
            }
        }
    }
    out
}
