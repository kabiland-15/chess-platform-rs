//! What a person likes their board to look like and how it behaves, kept per person.
//!
//! The settings are four *entities*, and each entity is one small integer in which every setting has its own bits:
//!
//! | entity     | what it holds                                                  |
//! |------------|----------------------------------------------------------------|
//! | `BOARD`    | the squares (board theme) and the room around the board        |
//! | `PIECES`   | which piece design, how big, tilted, shadowed                  |
//! | `ON_BOARD` | what is drawn on the board: coordinates, move dots, highlights |
//! | `MOVEMENT` | how pieces move: speed, pacing, click or drag, auto-queen      |
//!
//! [`FIELDS`] is the one table that says where each setting lives (entity, first bit, number of bits), what it may be, and
//! what it is when nobody has chosen. Everything else is generic over that table: packing a value into bits, reading it
//! back, checking a request, and describing the choices to the web page. Adding a setting is one new row; adding a board,
//! a room or a piece design is one new line in a catalogue below, plus its look in `web-client/`.
//!
//! # How the bits are stored
//!
//! What goes into the database is each entity's bits **XOR the entity's defaults**. So an entity that was never written
//! (a zero) reads as "all defaults", and a setting added next year reads as its default for every row written before it
//! existed, with no data migration. For that to stay true, a bit position is never reused for something else, and a
//! catalogue entry's number is never changed or recycled: retire an entry by leaving it out of the page's choices, not
//! by renumbering. The layout is pinned by a test below.

use serde_json::{Map, Value, json};

use crate::store::SettingsRecord;

// ---------------------------------------------------------------------- the catalogues
//
// Numbers are what is stored. They are forever: never change or reuse one.

/// One thing a choice can be: its stored number, the word the API uses, what the page calls it, and (pieces only) the
/// prefix of its drawings in the page's sprite.
#[derive(Debug, Clone, Copy)]
pub struct Choice {
    pub id: u32,
    pub code: &'static str,
    pub label: &'static str,
    pub sprite: &'static str,
}

const fn c(id: u32, code: &'static str, label: &'static str) -> Choice {
    Choice {
        id,
        code,
        label,
        sprite: "",
    }
}

/// The page around the board.
pub const ROOMS: &[Choice] = &[
    c(0, "club", "Club"),
    c(1, "library", "Library"),
    c(2, "parchment", "Parchment"),
    c(3, "night", "Night"),
    c(4, "harbour", "Harbour"),
    c(5, "velvet", "Velvet"),
    c(6, "daylight", "Daylight"),
];

/// The squares.
pub const BOARDS: &[Choice] = &[
    c(0, "classic", "Classic"),
    c(1, "green", "Tournament"),
    c(2, "slate", "Slate"),
    c(3, "marble", "Marble"),
    c(4, "walnut", "Walnut"),
    c(5, "ocean", "Ocean"),
    c(6, "rosewood", "Rosewood"),
    c(7, "sandstone", "Sandstone"),
    c(8, "midnight", "Midnight"),
    c(9, "graphite", "Graphite"),
];

/// The piece designs.
pub const PIECE_SETS: &[Choice] = &[
    Choice {
        id: 0,
        code: "modern",
        label: "Modern",
        sprite: "mo",
    },
    Choice {
        id: 1,
        code: "classic",
        label: "Classic",
        sprite: "cl",
    },
    Choice {
        id: 2,
        code: "gilded",
        label: "Gilded",
        sprite: "gd",
    },
    Choice {
        id: 3,
        code: "diagram",
        label: "Diagram",
        sprite: "dg",
    },
    Choice {
        id: 4,
        code: "neon",
        label: "Neon",
        sprite: "ne",
    },
];

pub const PIECE_SIZES: &[Choice] = &[
    c(0, "snug", "Snug"),
    c(1, "regular", "Regular"),
    c(2, "large", "Large"),
];

pub const SPEEDS: &[Choice] = &[
    c(0, "slow", "Slow"),
    c(1, "normal", "Normal"),
    c(2, "fast", "Fast"),
    c(3, "off", "No animation"),
];

// ---------------------------------------------------------------------- the fields

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Group {
    Board,
    Pieces,
    OnBoard,
    Movement,
}

impl Group {
    pub const ALL: [Group; 4] = [Group::Board, Group::Pieces, Group::OnBoard, Group::Movement];

    /// The key in the API's JSON.
    pub fn key(self) -> &'static str {
        match self {
            Group::Board => "board",
            Group::Pieces => "pieces",
            Group::OnBoard => "onBoard",
            Group::Movement => "movement",
        }
    }

    /// The entity's name in the database. Never changes.
    pub fn entity(self) -> &'static str {
        match self {
            Group::Board => "BOARD",
            Group::Pieces => "PIECES",
            Group::OnBoard => "ON_BOARD",
            Group::Movement => "MOVEMENT",
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub enum Kind {
    /// On or off. One bit.
    Flag,
    /// One of a catalogue.
    Choice(&'static [Choice]),
}

/// Where one setting lives and what it may be.
#[derive(Debug, Clone, Copy)]
pub struct Field {
    pub group: Group,
    /// The key in the API's JSON, inside its group.
    pub name: &'static str,
    /// What the settings page calls it.
    pub label: &'static str,
    /// The lowest bit it uses, and how many bits.
    pub shift: u32,
    pub width: u32,
    pub kind: Kind,
    /// The stored number (a choice's id, or 0/1 for a flag) when nobody has chosen.
    pub default: u32,
}

const fn flag(
    group: Group,
    name: &'static str,
    label: &'static str,
    shift: u32,
    on: bool,
) -> Field {
    Field {
        group,
        name,
        label,
        shift,
        width: 1,
        kind: Kind::Flag,
        default: on as u32,
    }
}

const fn choice(
    group: Group,
    name: &'static str,
    label: &'static str,
    shift: u32,
    width: u32,
    from: &'static [Choice],
    default: u32,
) -> Field {
    Field {
        group,
        name,
        label,
        shift,
        width,
        kind: Kind::Choice(from),
        default,
    }
}

/// Every setting, and the bits it owns. A bit belongs to one setting for ever.
pub const FIELDS: &[Field] = &[
    // BOARD: bits 0-4 the squares, bits 5-8 the room
    choice(Group::Board, "theme", "Board", 0, 5, BOARDS, 0),
    choice(Group::Board, "room", "Room", 5, 4, ROOMS, 0),
    // PIECES: bits 0-4 the design, 5-6 the size, 7 tilt, 8 shadow
    choice(Group::Pieces, "set", "Piece design", 0, 5, PIECE_SETS, 0),
    choice(Group::Pieces, "size", "Piece size", 5, 2, PIECE_SIZES, 1),
    flag(
        Group::Pieces,
        "tilt",
        "Pieces sit slightly askew, like real ones",
        7,
        true,
    ),
    flag(Group::Pieces, "shadow", "Pieces cast a shadow", 8, true),
    // ON_BOARD: one bit each
    flag(
        Group::OnBoard,
        "coordinates",
        "Show the file and rank letters",
        0,
        true,
    ),
    flag(
        Group::OnBoard,
        "legalMoves",
        "Show where a piece can go",
        1,
        true,
    ),
    flag(
        Group::OnBoard,
        "lastMove",
        "Highlight the last move",
        2,
        true,
    ),
    flag(Group::OnBoard, "scoreBar", "Show the score bar", 3, true),
    flag(
        Group::OnBoard,
        "checkGlow",
        "Glow on a king in check",
        4,
        true,
    ),
    flag(
        Group::OnBoard,
        "confirmResign",
        "Ask before resigning",
        5,
        true,
    ),
    flag(
        Group::OnBoard,
        "autoQueen",
        "Promote to a queen without asking",
        6,
        false,
    ),
    // MOVEMENT
    choice(Group::Movement, "speed", "Piece speed", 0, 2, SPEEDS, 1),
    flag(
        Group::Movement,
        "paceReply",
        "Give the computer's reply its own, slower pace",
        2,
        true,
    ),
    flag(
        Group::Movement,
        "clickToMove",
        "Move by clicking a piece, then a square",
        3,
        true,
    ),
    flag(
        Group::Movement,
        "dragToMove",
        "Move by dragging a piece",
        4,
        true,
    ),
];

fn field(group: Group, name: &str) -> Option<&'static Field> {
    FIELDS.iter().find(|f| f.group == group && f.name == name)
}

// ---------------------------------------------------------------------- packed values

/// All four entities, as bits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Packed {
    pub board: u32,
    pub pieces: u32,
    pub on_board: u32,
    pub movement: u32,
}

impl Packed {
    fn word(&self, g: Group) -> u32 {
        match g {
            Group::Board => self.board,
            Group::Pieces => self.pieces,
            Group::OnBoard => self.on_board,
            Group::Movement => self.movement,
        }
    }

    fn word_mut(&mut self, g: Group) -> &mut u32 {
        match g {
            Group::Board => &mut self.board,
            Group::Pieces => &mut self.pieces,
            Group::OnBoard => &mut self.on_board,
            Group::Movement => &mut self.movement,
        }
    }

    /// What nobody has chosen anything gives.
    pub fn defaults() -> Packed {
        let mut p = Packed {
            board: 0,
            pieces: 0,
            on_board: 0,
            movement: 0,
        };
        for f in FIELDS {
            p.put(f, f.default);
        }
        p
    }

    fn mask(f: &Field) -> u32 {
        ((1u32 << f.width) - 1) << f.shift
    }

    /// The number in the bits of `f`.
    pub fn get(&self, f: &Field) -> u32 {
        (self.word(f.group) & Self::mask(f)) >> f.shift
    }

    /// Puts `value` into the bits of `f`, and leaves every other bit alone.
    pub fn put(&mut self, f: &Field, value: u32) {
        let w = self.word_mut(f.group);
        *w = (*w & !Self::mask(f)) | ((value << f.shift) & Self::mask(f));
    }

    /// The rows to store, one per entity: the bits XOR that entity's defaults (see the module notes).
    pub fn to_record_words(self) -> Vec<(&'static str, u32)> {
        let d = Packed::defaults();
        Group::ALL
            .iter()
            .map(|g| (g.entity(), self.word(*g) ^ d.word(*g)))
            .collect()
    }

    /// The inverse of [`Packed::to_record_words`]. An entity with no row is all defaults. Unknown entities are ignored.
    pub fn from_record(record: Option<&SettingsRecord>) -> Packed {
        let d = Packed::defaults();
        let mut p = d;
        if let Some(r) = record {
            for g in Group::ALL {
                if let Some(stored) = r
                    .words
                    .iter()
                    .find(|(e, _)| e == g.entity())
                    .map(|(_, w)| *w)
                {
                    *p.word_mut(g) = stored ^ d.word(g);
                }
            }
        }
        p
    }

    /// The settings as the API shows them: words, not numbers.
    pub fn to_json(&self) -> Value {
        let mut out = Map::new();
        for g in Group::ALL {
            let mut group = Map::new();
            for f in FIELDS.iter().filter(|f| f.group == g) {
                let n = self.get(f);
                let v = match f.kind {
                    Kind::Flag => Value::Bool(n == 1),
                    // a number nobody knows (a hand edit, a retired entry) shows as the default rather than failing
                    Kind::Choice(list) => {
                        let found = list
                            .iter()
                            .find(|c| c.id == n)
                            .or_else(|| list.iter().find(|c| c.id == f.default));
                        Value::String(found.map_or("", |c| c.code).to_string())
                    }
                };
                group.insert(f.name.to_string(), v);
            }
            out.insert(g.key().to_string(), Value::Object(group));
        }
        Value::Object(out)
    }

    /// Applies a request on top of these settings. The request names only what changes. Every problem is reported, one
    /// line each, as `group.field: what is wrong`; nothing is applied unless there is none.
    pub fn apply(mut self, patch: &Value) -> Result<Packed, Vec<String>> {
        let mut reasons = Vec::new();
        let Some(groups) = patch.as_object() else {
            return Err(vec![
                "the body must be a JSON object such as {\"pieces\":{\"set\":\"gilded\"}}".into(),
            ]);
        };
        for (gkey, gval) in groups {
            let Some(g) = Group::ALL.iter().copied().find(|g| g.key() == gkey) else {
                reasons.push(format!(
                    "{gkey}: not a settings group (use {})",
                    keys(Group::ALL.iter().map(|g| g.key()))
                ));
                continue;
            };
            let Some(fields) = gval.as_object() else {
                reasons.push(format!("{gkey}: must be an object"));
                continue;
            };
            for (name, v) in fields {
                let Some(f) = field(g, name) else {
                    let known = FIELDS.iter().filter(|f| f.group == g).map(|f| f.name);
                    reasons.push(format!(
                        "{gkey}.{name}: not a setting (use {})",
                        keys(known)
                    ));
                    continue;
                };
                match (f.kind, v) {
                    (Kind::Flag, Value::Bool(b)) => self.put(f, *b as u32),
                    (Kind::Flag, _) => {
                        reasons.push(format!("{gkey}.{name}: must be true or false"))
                    }
                    (Kind::Choice(list), Value::String(s)) => {
                        match list.iter().find(|c| c.code == s) {
                            Some(c) => self.put(f, c.id),
                            None => reasons.push(format!(
                                "{gkey}.{name}: '{}' is not one of {}",
                                clip(s),
                                keys(list.iter().map(|c| c.code))
                            )),
                        }
                    }
                    (Kind::Choice(list), _) => reasons.push(format!(
                        "{gkey}.{name}: must be one of {}",
                        keys(list.iter().map(|c| c.code))
                    )),
                }
            }
        }
        // Moving needs at least one way to do it.
        let click = field(Group::Movement, "clickToMove").expect("in FIELDS");
        let drag = field(Group::Movement, "dragToMove").expect("in FIELDS");
        if self.get(click) == 0 && self.get(drag) == 0 {
            reasons
                .push("movement: at least one of clickToMove and dragToMove must stay on".into());
        }
        if reasons.is_empty() {
            Ok(self)
        } else {
            Err(reasons)
        }
    }
}

fn keys<'a>(items: impl Iterator<Item = &'a str>) -> String {
    items.collect::<Vec<_>>().join(", ")
}

/// A value somebody sent, cut short so an error line stays a line.
fn clip(s: &str) -> String {
    s.chars().take(24).collect()
}

/// What the settings page may offer: every setting, what it is called, what it can be, and its default. The page builds
/// its choices from this, so a new board only needs adding here and in the stylesheet.
pub fn options() -> Value {
    let fields: Vec<Value> = FIELDS
        .iter()
        .map(|f| {
            let base = json!({ "group": f.group.key(), "name": f.name, "label": f.label });
            let mut o = base.as_object().cloned().unwrap_or_default();
            match f.kind {
                Kind::Flag => {
                    o.insert("kind".into(), "flag".into());
                    o.insert("default".into(), Value::Bool(f.default == 1));
                }
                Kind::Choice(list) => {
                    o.insert("kind".into(), "choice".into());
                    let default = list
                        .iter()
                        .find(|c| c.id == f.default)
                        .map_or("", |c| c.code);
                    o.insert("default".into(), default.into());
                    let choices: Vec<Value> = list
                        .iter()
                        .map(|c| {
                            let mut v = json!({ "code": c.code, "label": c.label });
                            if !c.sprite.is_empty() {
                                v["sprite"] = c.sprite.into();
                            }
                            v
                        })
                        .collect();
                    o.insert("choices".into(), Value::Array(choices));
                }
            }
            Value::Object(o)
        })
        .collect();
    json!({ "fields": fields })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn body(v: Value) -> Packed {
        Packed::defaults().apply(&v).expect("valid")
    }

    #[test]
    fn no_two_settings_share_a_bit_and_every_default_fits() {
        for g in Group::ALL {
            let mut seen = 0u32;
            for f in FIELDS.iter().filter(|f| f.group == g) {
                let m = Packed::mask(f);
                assert_eq!(seen & m, 0, "{} overlaps another setting", f.name);
                seen |= m;
                assert!(
                    f.default < (1 << f.width),
                    "{} default does not fit",
                    f.name
                );
                if let Kind::Choice(list) = f.kind {
                    assert!(
                        list.iter().all(|c| c.id < (1 << f.width)),
                        "{}: a choice does not fit its bits",
                        f.name
                    );
                    assert!(
                        list.iter().any(|c| c.id == f.default),
                        "{}: the default is not a choice",
                        f.name
                    );
                    let mut ids: Vec<_> = list.iter().map(|c| c.id).collect();
                    ids.sort();
                    ids.dedup();
                    assert_eq!(
                        ids.len(),
                        list.len(),
                        "{}: two choices share a number",
                        f.name
                    );
                }
            }
        }
    }

    /// The numbers in the database. If this fails, a bit moved or a catalogue number changed: that corrupts every
    /// saved setting. Add to the layout, never change it.
    #[test]
    fn the_layout_is_pinned() {
        let p = body(json!({
            "board": { "theme": "slate", "room": "night" },
            "pieces": { "set": "diagram", "size": "large", "tilt": false, "shadow": true },
            "onBoard": { "coordinates": false, "autoQueen": true },
            "movement": { "speed": "fast", "dragToMove": false }
        }));
        // theme 2 | room 3 << 5
        assert_eq!(p.board, 2 | (3 << 5));
        // set 3 | size 2 << 5 | tilt 0 | shadow 1 << 8
        assert_eq!(p.pieces, 3 | (2 << 5) | (1 << 8));
        // every flag on except coordinates (bit 0), autoQueen (bit 6) on
        assert_eq!(p.on_board, 0b1111110);
        // speed 2 | paceReply 1<<2 | clickToMove 1<<3 | dragToMove 0
        assert_eq!(p.movement, 2 | (1 << 2) | (1 << 3));
        // and stored as XOR the defaults
        let d = Packed::defaults();
        assert_eq!(d.board, 0);
        assert_eq!(d.pieces, (1 << 5) | (1 << 7) | (1 << 8));
        assert_eq!(d.on_board, 0b0111111);
        assert_eq!(d.movement, 1 | (1 << 2) | (1 << 3) | (1 << 4));
    }

    #[test]
    fn nothing_stored_means_every_default_and_a_round_trip_changes_nothing() {
        assert_eq!(Packed::from_record(None), Packed::defaults());
        assert!(
            Packed::defaults()
                .to_record_words()
                .iter()
                .all(|(_, w)| *w == 0),
            "defaults store as zeros"
        );
        let p = body(
            json!({ "board": { "theme": "midnight" }, "pieces": { "set": "neon", "tilt": false }, "movement": { "speed": "off" } }),
        );
        let record = SettingsRecord {
            subject: "a".into(),
            words: p
                .to_record_words()
                .into_iter()
                .map(|(e, w)| (e.to_string(), w))
                .collect(),
            updated_at: Default::default(),
        };
        assert_eq!(Packed::from_record(Some(&record)), p);
    }

    #[test]
    fn a_request_changes_only_what_it_names() {
        let p = body(json!({ "pieces": { "set": "gilded" } }));
        let again = p
            .apply(&json!({ "onBoard": { "lastMove": false } }))
            .unwrap();
        let j = again.to_json();
        assert_eq!(j["pieces"]["set"], "gilded");
        assert_eq!(j["onBoard"]["lastMove"], false);
        assert_eq!(j["onBoard"]["coordinates"], true);
        assert_eq!(j["board"]["theme"], "classic");
        assert_eq!(j["movement"]["speed"], "normal");
    }

    #[test]
    fn bad_requests_say_what_is_wrong_and_change_nothing() {
        let d = Packed::defaults();
        let reasons = d
            .apply(&json!({ "board": { "theme": "nope", "color": 1 }, "pieces": { "tilt": "yes" }, "sounds": {}, "movement": 3 }))
            .unwrap_err();
        assert_eq!(reasons.len(), 5, "{reasons:?}");
        assert!(
            reasons
                .iter()
                .any(|r| r.starts_with("board.theme: 'nope' is not one of classic"))
        );
        assert!(
            reasons
                .iter()
                .any(|r| r.starts_with("board.color: not a setting"))
        );
        assert!(
            reasons
                .iter()
                .any(|r| r.starts_with("pieces.tilt: must be true or false"))
        );
        assert!(
            reasons
                .iter()
                .any(|r| r.starts_with("sounds: not a settings group"))
        );
        assert!(
            reasons
                .iter()
                .any(|r| r.starts_with("movement: must be an object"))
        );
        assert!(d.apply(&json!([1, 2])).is_err());
        assert!(d.apply(&json!("x")).is_err());
    }

    #[test]
    fn a_way_to_move_must_stay_on() {
        let d = Packed::defaults();
        assert!(
            d.apply(&json!({ "movement": { "dragToMove": false } }))
                .is_ok()
        );
        let reasons = d
            .apply(&json!({ "movement": { "dragToMove": false, "clickToMove": false } }))
            .unwrap_err();
        assert!(reasons[0].contains("at least one"));
    }

    #[test]
    fn an_unknown_stored_number_shows_as_the_default() {
        let mut p = Packed::defaults();
        let f = field(Group::Board, "theme").unwrap();
        p.put(f, 31);
        assert_eq!(p.to_json()["board"]["theme"], "classic");
    }

    #[test]
    fn a_setting_added_later_reads_as_its_default_for_old_rows() {
        // An old row from before `autoQueen` and `shadow` existed: those bits are zero in storage, which means "default".
        let old = SettingsRecord {
            subject: "a".into(),
            words: vec![("ON_BOARD".into(), 0b0000001), ("PIECES".into(), 0)],
            updated_at: Default::default(),
        };
        let p = Packed::from_record(Some(&old));
        let j = p.to_json();
        assert_eq!(
            j["onBoard"]["coordinates"], false,
            "the one bit that was changed"
        );
        assert_eq!(j["onBoard"]["autoQueen"], false);
        assert_eq!(j["pieces"]["shadow"], true);
    }

    #[test]
    fn options_list_every_setting_with_its_default() {
        let o = options();
        let fields = o["fields"].as_array().unwrap();
        assert_eq!(fields.len(), FIELDS.len());
        let theme = fields.iter().find(|f| f["name"] == "theme").unwrap();
        assert_eq!(theme["default"], "classic");
        assert_eq!(theme["choices"].as_array().unwrap().len(), BOARDS.len());
        let set = fields.iter().find(|f| f["name"] == "set").unwrap();
        assert_eq!(set["choices"][2]["sprite"], "gd");
    }

    /// Every board, room and piece design the server offers must be drawn by the page. Otherwise someone could choose
    /// something that looks like nothing.
    #[test]
    fn the_page_can_draw_everything_the_server_offers() {
        let css = include_str!("../../../web-client/style.css");
        let html = include_str!("../../../web-client/index.html");
        for b in BOARDS {
            assert!(
                css.contains(&format!("[data-board=\"{}\"]", b.code)),
                "no board look for {}",
                b.code
            );
        }
        for r in ROOMS {
            assert!(
                css.contains(&format!("[data-room=\"{}\"]", r.code)),
                "no room look for {}",
                r.code
            );
        }
        for s in PIECE_SETS {
            for color in ["w", "b"] {
                for kind in ["p", "r", "n", "b", "q", "k"] {
                    let id = format!("id=\"{}-{color}-{kind}\"", s.sprite);
                    assert!(
                        html.contains(&id),
                        "no drawing {id} for the {} pieces",
                        s.code
                    );
                }
            }
        }
    }
}
