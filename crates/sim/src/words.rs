//! What the invented things are called.

pub(crate) const FIRST_NAMES: [&str; 12] =
    ["Robin", "Kim", "Sascha", "Noor", "Jules", "Mika", "Toni", "Remy", "Ash", "Lou", "Ira", "Bo"];
pub(crate) const LAST_NAMES: [&str; 10] =
    ["Vale", "Marsh", "Holm", "Quill", "Reed", "Thorn", "Birch", "Lark", "Stone", "Wells"];
pub(crate) const SPACES: [&str; 8] = [
    "Boatyard",
    "Garden",
    "Workshop",
    "Orchard",
    "Observatory",
    "Bakery",
    "Lighthouse",
    "Print room",
];
pub(crate) const THEMES: [&str; 12] = [
    "Greenhouse",
    "Rowing boat",
    "Clock tower",
    "Bird hide",
    "Stone oven",
    "Telescope mount",
    "Kite festival",
    "Harbor map",
    "Cider press",
    "Wooden bridge",
    "Reading corner",
    "Bee hives",
];
pub(crate) const STAGES_OF_WORK: [&str; 6] =
    ["Plans", "First build", "Repairs", "Opening", "Upkeep", "Trials"];
pub(crate) const VERBS: [&str; 14] = [
    "Measure",
    "Sand",
    "Paint",
    "Order",
    "Sketch",
    "Assemble",
    "Check",
    "Clean",
    "Repair",
    "Label",
    "Carry",
    "Polish",
    "Test",
    "Photograph",
];
pub(crate) const THINGS: [&str; 16] = [
    "the hull",
    "the oak bench",
    "the window frames",
    "the brass fittings",
    "the signs",
    "the roof tiles",
    "the canvas",
    "the shelves",
    "the rope ladder",
    "the seed trays",
    "the lamp housing",
    "the gate",
    "the water tank",
    "the tool rack",
    "the map case",
    "the stove",
];
pub(crate) const REMARKS: [&str; 6] = [
    "Looks good.",
    "Can this wait until <b>Thursday</b>?",
    "The delivery is late.",
    "I moved the tools to the shed.",
    "Two pieces are missing.",
    "Done, please have a look.",
];

/// The smallest PNG there is: one gray pixel.
pub(crate) const PIXEL: &[u8] = &[
    0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0, 0, 0, 13, b'I', b'H', b'D', b'R', 0, 0, 0,
    1, 0, 0, 0, 1, 8, 0, 0, 0, 0, 0x3A, 0x7E, 0x9B, 0x55, 0, 0, 0, 10, b'I', b'D', b'A', b'T',
    0x78, 0x9C, 0x63, 0x68, 0, 0, 0, 0x82, 0, 0x81, 0x77, 0xCD, 0x72, 0xB6, 0, 0, 0, 0, b'I', b'E',
    b'N', b'D', 0xAE, 0x42, 0x60, 0x82,
];
