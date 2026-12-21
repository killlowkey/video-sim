//! Embedded real-photograph event image library shared by ITC, Uniview, and ONVIF.
//!
//! All JPEG files live under `crates/sim-proto/assets/events/` with source and license
//! attribution documented in `crates/sim-proto/assets/events/ATTRIBUTION.md`.

use std::sync::OnceLock;

use crate::itc_events::base64_encode;

/// Pixel rectangle `(left, top, right, bottom)` inside a panorama image.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PixelRect {
    pub(crate) left: u32,
    pub(crate) top: u32,
    pub(crate) right: u32,
    pub(crate) bottom: u32,
}

impl PixelRect {
    pub(crate) const fn width(self) -> u32 {
        self.right.saturating_sub(self.left)
    }

    pub(crate) const fn height(self) -> u32 {
        self.bottom.saturating_sub(self.top)
    }

    /// Convert pixel coordinates into Uniview LiteAPI 0..9999 normalized string `"x1,y1;x2,y2"`.
    pub(crate) fn uniview_position(self, pano_w: u32, pano_h: u32) -> String {
        let (x1, y1, x2, y2) = self.normalized_10000(pano_w, pano_h);
        format!("{x1},{y1};{x2},{y2}")
    }

    /// Convert pixel coordinates into 0..9999 normalized `(left, top, right, bottom)`.
    pub(crate) fn normalized_10000(self, pano_w: u32, pano_h: u32) -> (u32, u32, u32, u32) {
        let w = pano_w.max(1);
        let h = pano_h.max(1);
        let x1 = ((u64::from(self.left) * 9999) / u64::from(w)).min(9998) as u32;
        let y1 = ((u64::from(self.top) * 9999) / u64::from(h)).min(9998) as u32;
        let x2 = ((u64::from(self.right) * 9999) / u64::from(w))
            .max(u64::from(x1) + 1)
            .min(9999) as u32;
        let y2 = ((u64::from(self.bottom) * 9999) / u64::from(h))
            .max(u64::from(y1) + 1)
            .min(9999) as u32;
        (x1, y1, x2, y2)
    }

    /// Convert pixel coordinates into 0.0..100.0 percentage polygon `(point_x, point_y)` for ITC `TargetRegion`.
    pub(crate) fn itc_region_pct(self, pano_w: u32, pano_h: u32) -> ([f64; 4], [f64; 4]) {
        let w = f64::from(pano_w.max(1));
        let h = f64::from(pano_h.max(1));
        let x1 = ((f64::from(self.left) * 1000.0 / w).round()) / 10.0;
        let y1 = ((f64::from(self.top) * 1000.0 / h).round()) / 10.0;
        let x2 = ((f64::from(self.right) * 1000.0 / w).round()) / 10.0;
        let y2 = ((f64::from(self.bottom) * 1000.0 / h).round()) / 10.0;
        ([x1, x2, x2, x1], [y1, y1, y2, y2])
    }
}

/// One embedded JPEG photograph with lazy-cached Base64 representation.
pub(crate) struct PhotoAsset {
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) name: &'static str,
    pub(crate) bytes: &'static [u8],
    pub(crate) width: u32,
    pub(crate) height: u32,
    b64: OnceLock<String>,
}

impl PhotoAsset {
    const fn new(name: &'static str, bytes: &'static [u8], width: u32, height: u32) -> Self {
        Self {
            name,
            bytes,
            width,
            height,
            b64: OnceLock::new(),
        }
    }

    pub(crate) fn base64(&self) -> &str {
        self.b64.get_or_init(|| base64_encode(self.bytes))
    }

    pub(crate) fn base64_and_len(&self) -> (&str, usize) {
        (self.base64(), self.bytes.len())
    }
}

/// Multi-object crops from one street panorama for Uniview structured notifications.
pub(crate) struct StructureAssets {
    pub(crate) face: &'static PhotoAsset,
    pub(crate) face_box: PixelRect,
    pub(crate) person: &'static PhotoAsset,
    pub(crate) person_box: PixelRect,
    pub(crate) vehicle: &'static PhotoAsset,
    pub(crate) vehicle_box: PixelRect,
    pub(crate) plate: &'static PhotoAsset,
    pub(crate) plate_box: PixelRect,
}

/// Complete real-photo bundle for one event scene.
pub(crate) struct SceneBundle {
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) id: &'static str,
    pub(crate) panorama: &'static PhotoAsset,
    pub(crate) target: &'static PhotoAsset,
    pub(crate) target_box: PixelRect,
    pub(crate) cap_face: Option<&'static PhotoAsset>,
    pub(crate) cap_face_box: Option<PixelRect>,
    pub(crate) lib_face: Option<&'static PhotoAsset>,
    pub(crate) plate: Option<&'static PhotoAsset>,
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) plate_box: Option<PixelRect>,
    pub(crate) structure: Option<&'static StructureAssets>,
}

impl SceneBundle {
    pub(crate) fn cap_face_or_target(&self) -> &'static PhotoAsset {
        self.cap_face.unwrap_or(self.target)
    }

    pub(crate) fn lib_face_or_target(&self) -> &'static PhotoAsset {
        self.lib_face.unwrap_or_else(|| self.cap_face_or_target())
    }

    pub(crate) fn plate_or_target(&self) -> &'static PhotoAsset {
        self.plate.unwrap_or(self.target)
    }

    pub(crate) fn face_box(&self) -> PixelRect {
        self.cap_face_box.unwrap_or(self.target_box)
    }
}

static ACCESS_CONTROL_ABNORMAL_PANO: PhotoAsset = PhotoAsset::new(
    "access_control_abnormal_pano.jpg",
    include_bytes!("../assets/events/access_control_abnormal_pano.jpg"),
    512,
    340,
);
static ACCESS_CONTROL_ABNORMAL_TARGET: PhotoAsset = PhotoAsset::new(
    "access_control_abnormal_target.jpg",
    include_bytes!("../assets/events/access_control_abnormal_target.jpg"),
    221,
    149,
);
static SCENE_ACCESS_CONTROL_ABNORMAL: SceneBundle = SceneBundle {
    id: "access_control_abnormal",
    panorama: &ACCESS_CONTROL_ABNORMAL_PANO,
    target: &ACCESS_CONTROL_ABNORMAL_TARGET,
    target_box: PixelRect {
        left: 230,
        top: 143,
        right: 451,
        bottom: 292,
    },
    cap_face: None,
    cap_face_box: None,
    lib_face: None,
    plate: None,
    plate_box: None,
    structure: None,
};

static BAR_COUNTER_HYGIENE_PANO: PhotoAsset = PhotoAsset::new(
    "bar_counter_hygiene_pano.jpg",
    include_bytes!("../assets/events/bar_counter_hygiene_pano.jpg"),
    500,
    473,
);
static BAR_COUNTER_HYGIENE_TARGET: PhotoAsset = PhotoAsset::new(
    "bar_counter_hygiene_target.jpg",
    include_bytes!("../assets/events/bar_counter_hygiene_target.jpg"),
    240,
    203,
);
static SCENE_BAR_COUNTER_HYGIENE: SceneBundle = SceneBundle {
    id: "bar_counter_hygiene",
    panorama: &BAR_COUNTER_HYGIENE_PANO,
    target: &BAR_COUNTER_HYGIENE_TARGET,
    target_box: PixelRect {
        left: 60,
        top: 85,
        right: 440,
        bottom: 407,
    },
    cap_face: None,
    cap_face_box: None,
    lib_face: None,
    plate: None,
    plate_box: None,
    structure: None,
};

static BARE_SOIL_PANO: PhotoAsset = PhotoAsset::new(
    "bare_soil_pano.jpg",
    include_bytes!("../assets/events/bare_soil_pano.jpg"),
    512,
    341,
);
static BARE_SOIL_TARGET: PhotoAsset = PhotoAsset::new(
    "bare_soil_target.jpg",
    include_bytes!("../assets/events/bare_soil_target.jpg"),
    240,
    140,
);
static SCENE_BARE_SOIL: SceneBundle = SceneBundle {
    id: "bare_soil",
    panorama: &BARE_SOIL_PANO,
    target: &BARE_SOIL_TARGET,
    target_box: PixelRect {
        left: 72,
        top: 82,
        right: 492,
        bottom: 327,
    },
    cap_face: None,
    cap_face_box: None,
    lib_face: None,
    plate: None,
    plate_box: None,
    structure: None,
};

static CAPTURE_PEOPLE_PANO: PhotoAsset = PhotoAsset::new(
    "capture_people_pano.jpg",
    include_bytes!("../assets/events/capture_people_pano.jpg"),
    500,
    333,
);
static CAPTURE_PEOPLE_TARGET: PhotoAsset = PhotoAsset::new(
    "capture_people_target.jpg",
    include_bytes!("../assets/events/capture_people_target.jpg"),
    120,
    233,
);
static SCENE_CAPTURE_PEOPLE: SceneBundle = SceneBundle {
    id: "capture_people",
    panorama: &CAPTURE_PEOPLE_PANO,
    target: &CAPTURE_PEOPLE_TARGET,
    target_box: PixelRect {
        left: 180,
        top: 93,
        right: 300,
        bottom: 326,
    },
    cap_face: None,
    cap_face_box: None,
    lib_face: None,
    plate: None,
    plate_box: None,
    structure: None,
};

static CHANNEL_OCCUPATION_PANO: PhotoAsset = PhotoAsset::new(
    "channel_occupation_pano.jpg",
    include_bytes!("../assets/events/channel_occupation_pano.jpg"),
    512,
    342,
);
static CHANNEL_OCCUPATION_TARGET: PhotoAsset = PhotoAsset::new(
    "channel_occupation_target.jpg",
    include_bytes!("../assets/events/channel_occupation_target.jpg"),
    240,
    160,
);
static SCENE_CHANNEL_OCCUPATION: SceneBundle = SceneBundle {
    id: "channel_occupation",
    panorama: &CHANNEL_OCCUPATION_PANO,
    target: &CHANNEL_OCCUPATION_TARGET,
    target_box: PixelRect {
        left: 31,
        top: 41,
        right: 451,
        bottom: 321,
    },
    cap_face: None,
    cap_face_box: None,
    lib_face: None,
    plate: None,
    plate_box: None,
    structure: None,
};

static CLIMB_DETECTION_PANO: PhotoAsset = PhotoAsset::new(
    "climb_detection_pano.jpg",
    include_bytes!("../assets/events/climb_detection_pano.jpg"),
    512,
    499,
);
static CLIMB_DETECTION_TARGET: PhotoAsset = PhotoAsset::new(
    "climb_detection_target.jpg",
    include_bytes!("../assets/events/climb_detection_target.jpg"),
    179,
    240,
);
static SCENE_CLIMB_DETECTION: SceneBundle = SceneBundle {
    id: "climb_detection",
    panorama: &CLIMB_DETECTION_PANO,
    target: &CLIMB_DETECTION_TARGET,
    target_box: PixelRect {
        left: 102,
        top: 90,
        right: 384,
        bottom: 469,
    },
    cap_face: None,
    cap_face_box: None,
    lib_face: None,
    plate: None,
    plate_box: None,
    structure: None,
};

static CONSTRUCTION_OCCUPY_ROAD_PANO: PhotoAsset = PhotoAsset::new(
    "construction_occupy_road_pano.jpg",
    include_bytes!("../assets/events/construction_occupy_road_pano.jpg"),
    512,
    522,
);
static CONSTRUCTION_OCCUPY_ROAD_TARGET: PhotoAsset = PhotoAsset::new(
    "construction_occupy_road_target.jpg",
    include_bytes!("../assets/events/construction_occupy_road_target.jpg"),
    230,
    240,
);
static SCENE_CONSTRUCTION_OCCUPY_ROAD: SceneBundle = SceneBundle {
    id: "construction_occupy_road",
    panorama: &CONSTRUCTION_OCCUPY_ROAD_PANO,
    target: &CONSTRUCTION_OCCUPY_ROAD_TARGET,
    target_box: PixelRect {
        left: 61,
        top: 73,
        right: 471,
        bottom: 501,
    },
    cap_face: None,
    cap_face_box: None,
    lib_face: None,
    plate: None,
    plate_box: None,
    structure: None,
};

static CROWD_GATHERING_PANO: PhotoAsset = PhotoAsset::new(
    "crowd_gathering_pano.jpg",
    include_bytes!("../assets/events/crowd_gathering_pano.jpg"),
    512,
    341,
);
static CROWD_GATHERING_TARGET: PhotoAsset = PhotoAsset::new(
    "crowd_gathering_target.jpg",
    include_bytes!("../assets/events/crowd_gathering_target.jpg"),
    240,
    156,
);
static SCENE_CROWD_GATHERING: SceneBundle = SceneBundle {
    id: "crowd_gathering",
    panorama: &CROWD_GATHERING_PANO,
    target: &CROWD_GATHERING_TARGET,
    target_box: PixelRect {
        left: 51,
        top: 41,
        right: 471,
        bottom: 314,
    },
    cap_face: None,
    cap_face_box: None,
    lib_face: None,
    plate: None,
    plate_box: None,
    structure: None,
};

static DAMAGE_DETECTION_PANO: PhotoAsset = PhotoAsset::new(
    "damage_detection_pano.jpg",
    include_bytes!("../assets/events/damage_detection_pano.jpg"),
    512,
    341,
);
static DAMAGE_DETECTION_TARGET: PhotoAsset = PhotoAsset::new(
    "damage_detection_target.jpg",
    include_bytes!("../assets/events/damage_detection_target.jpg"),
    240,
    165,
);
static SCENE_DAMAGE_DETECTION: SceneBundle = SceneBundle {
    id: "damage_detection",
    panorama: &DAMAGE_DETECTION_PANO,
    target: &DAMAGE_DETECTION_TARGET,
    target_box: PixelRect {
        left: 195,
        top: 123,
        right: 492,
        bottom: 327,
    },
    cap_face: None,
    cap_face_box: None,
    lib_face: None,
    plate: None,
    plate_box: None,
    structure: None,
};

static DANGER_ZONE_PANO: PhotoAsset = PhotoAsset::new(
    "danger_zone_pano.jpg",
    include_bytes!("../assets/events/danger_zone_pano.jpg"),
    512,
    341,
);
static DANGER_ZONE_TARGET: PhotoAsset = PhotoAsset::new(
    "danger_zone_target.jpg",
    include_bytes!("../assets/events/danger_zone_target.jpg"),
    240,
    218,
);
static SCENE_DANGER_ZONE: SceneBundle = SceneBundle {
    id: "danger_zone",
    panorama: &DANGER_ZONE_PANO,
    target: &DANGER_ZONE_TARGET,
    target_box: PixelRect {
        left: 72,
        top: 17,
        right: 399,
        bottom: 314,
    },
    cap_face: None,
    cap_face_box: None,
    lib_face: None,
    plate: None,
    plate_box: None,
    structure: None,
};

static EBIKE_ELEVATOR_PANO: PhotoAsset = PhotoAsset::new(
    "ebike_elevator_pano.jpg",
    include_bytes!("../assets/events/ebike_elevator_pano.jpg"),
    512,
    352,
);
static EBIKE_ELEVATOR_TARGET: PhotoAsset = PhotoAsset::new(
    "ebike_elevator_target.jpg",
    include_bytes!("../assets/events/ebike_elevator_target.jpg"),
    240,
    231,
);
static SCENE_EBIKE_ELEVATOR: SceneBundle = SceneBundle {
    id: "ebike_elevator",
    panorama: &EBIKE_ELEVATOR_PANO,
    target: &EBIKE_ELEVATOR_TARGET,
    target_box: PixelRect {
        left: 77,
        top: 28,
        right: 399,
        bottom: 338,
    },
    cap_face: None,
    cap_face_box: None,
    lib_face: None,
    plate: None,
    plate_box: None,
    structure: None,
};

static EMERGENCY_LANE_OCCUPANCY_PANO: PhotoAsset = PhotoAsset::new(
    "emergency_lane_occupancy_pano.jpg",
    include_bytes!("../assets/events/emergency_lane_occupancy_pano.jpg"),
    512,
    384,
);
static EMERGENCY_LANE_OCCUPANCY_TARGET: PhotoAsset = PhotoAsset::new(
    "emergency_lane_occupancy_target.jpg",
    include_bytes!("../assets/events/emergency_lane_occupancy_target.jpg"),
    169,
    238,
);
static SCENE_EMERGENCY_LANE_OCCUPANCY: SceneBundle = SceneBundle {
    id: "emergency_lane_occupancy",
    panorama: &EMERGENCY_LANE_OCCUPANCY_PANO,
    target: &EMERGENCY_LANE_OCCUPANCY_TARGET,
    target_box: PixelRect {
        left: 179,
        top: 115,
        right: 348,
        bottom: 353,
    },
    cap_face: None,
    cap_face_box: None,
    lib_face: None,
    plate: None,
    plate_box: None,
    structure: None,
};

static FACE_PERSON_PANO: PhotoAsset = PhotoAsset::new(
    "face_person_pano.jpg",
    include_bytes!("../assets/events/face_person_pano.jpg"),
    512,
    515,
);
static FACE_PERSON_TARGET: PhotoAsset = PhotoAsset::new(
    "face_person_target.jpg",
    include_bytes!("../assets/events/face_person_target.jpg"),
    198,
    240,
);
static FACE_PERSON_CAP_FACE: PhotoAsset = PhotoAsset::new(
    "face_person_cap_face.jpg",
    include_bytes!("../assets/events/face_person_cap_face.jpg"),
    176,
    220,
);
static FACE_PERSON_LIB_FACE: PhotoAsset = PhotoAsset::new(
    "face_person_lib_face.jpg",
    include_bytes!("../assets/events/face_person_lib_face.jpg"),
    194,
    220,
);
static SCENE_FACE_PERSON: SceneBundle = SceneBundle {
    id: "face_person",
    panorama: &FACE_PERSON_PANO,
    target: &FACE_PERSON_TARGET,
    target_box: PixelRect {
        left: 133,
        top: 52,
        right: 379,
        bottom: 350,
    },
    cap_face: Some(&FACE_PERSON_CAP_FACE),
    cap_face_box: Some(PixelRect {
        left: 143,
        top: 52,
        right: 369,
        bottom: 335,
    }),
    lib_face: Some(&FACE_PERSON_LIB_FACE),
    plate: None,
    plate_box: None,
    structure: None,
};

static FALLING_OBJECTS_PANO: PhotoAsset = PhotoAsset::new(
    "falling_objects_pano.jpg",
    include_bytes!("../assets/events/falling_objects_pano.jpg"),
    512,
    344,
);
static FALLING_OBJECTS_TARGET: PhotoAsset = PhotoAsset::new(
    "falling_objects_target.jpg",
    include_bytes!("../assets/events/falling_objects_target.jpg"),
    240,
    192,
);
static SCENE_FALLING_OBJECTS: SceneBundle = SceneBundle {
    id: "falling_objects",
    panorama: &FALLING_OBJECTS_PANO,
    target: &FALLING_OBJECTS_TARGET,
    target_box: PixelRect {
        left: 92,
        top: 41,
        right: 420,
        bottom: 303,
    },
    cap_face: None,
    cap_face_box: None,
    lib_face: None,
    plate: None,
    plate_box: None,
    structure: None,
};

static FENCE_CLIMBING_PANO: PhotoAsset = PhotoAsset::new(
    "fence_climbing_pano.jpg",
    include_bytes!("../assets/events/fence_climbing_pano.jpg"),
    500,
    332,
);
static FENCE_CLIMBING_TARGET: PhotoAsset = PhotoAsset::new(
    "fence_climbing_target.jpg",
    include_bytes!("../assets/events/fence_climbing_target.jpg"),
    240,
    201,
);
static SCENE_FENCE_CLIMBING: SceneBundle = SceneBundle {
    id: "fence_climbing",
    panorama: &FENCE_CLIMBING_PANO,
    target: &FENCE_CLIMBING_TARGET,
    target_box: PixelRect {
        left: 70,
        top: 53,
        right: 380,
        bottom: 312,
    },
    cap_face: None,
    cap_face_box: None,
    lib_face: None,
    plate: None,
    plate_box: None,
    structure: None,
};

static FIGHT_DETECTION_PANO: PhotoAsset = PhotoAsset::new(
    "fight_detection_pano.jpg",
    include_bytes!("../assets/events/fight_detection_pano.jpg"),
    512,
    362,
);
static FIGHT_DETECTION_TARGET: PhotoAsset = PhotoAsset::new(
    "fight_detection_target.jpg",
    include_bytes!("../assets/events/fight_detection_target.jpg"),
    240,
    189,
);
static SCENE_FIGHT_DETECTION: SceneBundle = SceneBundle {
    id: "fight_detection",
    panorama: &FIGHT_DETECTION_PANO,
    target: &FIGHT_DETECTION_TARGET,
    target_box: PixelRect {
        left: 92,
        top: 29,
        right: 486,
        bottom: 340,
    },
    cap_face: None,
    cap_face_box: None,
    lib_face: None,
    plate: None,
    plate_box: None,
    structure: None,
};

static FIRE_EQUIPMENT_ABNORMAL_PANO: PhotoAsset = PhotoAsset::new(
    "fire_equipment_abnormal_pano.jpg",
    include_bytes!("../assets/events/fire_equipment_abnormal_pano.jpg"),
    512,
    410,
);
static FIRE_EQUIPMENT_ABNORMAL_TARGET: PhotoAsset = PhotoAsset::new(
    "fire_equipment_abnormal_target.jpg",
    include_bytes!("../assets/events/fire_equipment_abnormal_target.jpg"),
    143,
    240,
);
static SCENE_FIRE_EQUIPMENT_ABNORMAL: SceneBundle = SceneBundle {
    id: "fire_equipment_abnormal",
    panorama: &FIRE_EQUIPMENT_ABNORMAL_PANO,
    target: &FIRE_EQUIPMENT_ABNORMAL_TARGET,
    target_box: PixelRect {
        left: 133,
        top: 33,
        right: 348,
        bottom: 394,
    },
    cap_face: None,
    cap_face_box: None,
    lib_face: None,
    plate: None,
    plate_box: None,
    structure: None,
};

static FLOW_HEAT_STATISTICS_PANO: PhotoAsset = PhotoAsset::new(
    "flow_heat_statistics_pano.jpg",
    include_bytes!("../assets/events/flow_heat_statistics_pano.jpg"),
    500,
    333,
);
static FLOW_HEAT_STATISTICS_TARGET: PhotoAsset = PhotoAsset::new(
    "flow_heat_statistics_target.jpg",
    include_bytes!("../assets/events/flow_heat_statistics_target.jpg"),
    240,
    186,
);
static SCENE_FLOW_HEAT_STATISTICS: SceneBundle = SceneBundle {
    id: "flow_heat_statistics",
    panorama: &FLOW_HEAT_STATISTICS_PANO,
    target: &FLOW_HEAT_STATISTICS_TARGET,
    target_box: PixelRect {
        left: 110,
        top: 80,
        right: 410,
        bottom: 313,
    },
    cap_face: None,
    cap_face_box: None,
    lib_face: None,
    plate: None,
    plate_box: None,
    structure: None,
};

static GARBAGE_EXPOSURE_PANO: PhotoAsset = PhotoAsset::new(
    "garbage_exposure_pano.jpg",
    include_bytes!("../assets/events/garbage_exposure_pano.jpg"),
    512,
    342,
);
static GARBAGE_EXPOSURE_TARGET: PhotoAsset = PhotoAsset::new(
    "garbage_exposure_target.jpg",
    include_bytes!("../assets/events/garbage_exposure_target.jpg"),
    169,
    164,
);
static SCENE_GARBAGE_EXPOSURE: SceneBundle = SceneBundle {
    id: "garbage_exposure",
    panorama: &GARBAGE_EXPOSURE_PANO,
    target: &GARBAGE_EXPOSURE_TARGET,
    target_box: PixelRect {
        left: 230,
        top: 144,
        right: 399,
        bottom: 308,
    },
    cap_face: None,
    cap_face_box: None,
    lib_face: None,
    plate: None,
    plate_box: None,
    structure: None,
};

static GARBAGE_OVERFLOW_PANO: PhotoAsset = PhotoAsset::new(
    "garbage_overflow_pano.jpg",
    include_bytes!("../assets/events/garbage_overflow_pano.jpg"),
    512,
    341,
);
static GARBAGE_OVERFLOW_TARGET: PhotoAsset = PhotoAsset::new(
    "garbage_overflow_target.jpg",
    include_bytes!("../assets/events/garbage_overflow_target.jpg"),
    240,
    160,
);
static SCENE_GARBAGE_OVERFLOW: SceneBundle = SceneBundle {
    id: "garbage_overflow",
    panorama: &GARBAGE_OVERFLOW_PANO,
    target: &GARBAGE_OVERFLOW_TARGET,
    target_box: PixelRect {
        left: 41,
        top: 41,
        right: 471,
        bottom: 327,
    },
    cap_face: None,
    cap_face_box: None,
    lib_face: None,
    plate: None,
    plate_box: None,
    structure: None,
};

static GENERAL_SURVEILLANCE_PANO: PhotoAsset = PhotoAsset::new(
    "general_surveillance_pano.jpg",
    include_bytes!("../assets/events/general_surveillance_pano.jpg"),
    512,
    329,
);
static GENERAL_SURVEILLANCE_TARGET: PhotoAsset = PhotoAsset::new(
    "general_surveillance_target.jpg",
    include_bytes!("../assets/events/general_surveillance_target.jpg"),
    226,
    152,
);
static SCENE_GENERAL_SURVEILLANCE: SceneBundle = SceneBundle {
    id: "general_surveillance",
    panorama: &GENERAL_SURVEILLANCE_PANO,
    target: &GENERAL_SURVEILLANCE_TARGET,
    target_box: PixelRect {
        left: 143,
        top: 138,
        right: 369,
        bottom: 290,
    },
    cap_face: None,
    cap_face_box: None,
    lib_face: None,
    plate: None,
    plate_box: None,
    structure: None,
};

static GOODS_MISPLACED_PANO: PhotoAsset = PhotoAsset::new(
    "goods_misplaced_pano.jpg",
    include_bytes!("../assets/events/goods_misplaced_pano.jpg"),
    512,
    341,
);
static GOODS_MISPLACED_TARGET: PhotoAsset = PhotoAsset::new(
    "goods_misplaced_target.jpg",
    include_bytes!("../assets/events/goods_misplaced_target.jpg"),
    240,
    156,
);
static SCENE_GOODS_MISPLACED: SceneBundle = SceneBundle {
    id: "goods_misplaced",
    panorama: &GOODS_MISPLACED_PANO,
    target: &GOODS_MISPLACED_TARGET,
    target_box: PixelRect {
        left: 41,
        top: 41,
        right: 471,
        bottom: 321,
    },
    cap_face: None,
    cap_face_box: None,
    lib_face: None,
    plate: None,
    plate_box: None,
    structure: None,
};

static HELMET_MISSING_PANO: PhotoAsset = PhotoAsset::new(
    "helmet_missing_pano.jpg",
    include_bytes!("../assets/events/helmet_missing_pano.jpg"),
    512,
    499,
);
static HELMET_MISSING_TARGET: PhotoAsset = PhotoAsset::new(
    "helmet_missing_target.jpg",
    include_bytes!("../assets/events/helmet_missing_target.jpg"),
    153,
    240,
);
static SCENE_HELMET_MISSING: SceneBundle = SceneBundle {
    id: "helmet_missing",
    panorama: &HELMET_MISSING_PANO,
    target: &HELMET_MISSING_TARGET,
    target_box: PixelRect {
        left: 82,
        top: 30,
        right: 317,
        bottom: 399,
    },
    cap_face: None,
    cap_face_box: None,
    lib_face: None,
    plate: None,
    plate_box: None,
    structure: None,
};

static HIGH_ALTITUDE_SEATBELT_PANO: PhotoAsset = PhotoAsset::new(
    "high_altitude_seatbelt_pano.jpg",
    include_bytes!("../assets/events/high_altitude_seatbelt_pano.jpg"),
    512,
    334,
);
static HIGH_ALTITUDE_SEATBELT_TARGET: PhotoAsset = PhotoAsset::new(
    "high_altitude_seatbelt_target.jpg",
    include_bytes!("../assets/events/high_altitude_seatbelt_target.jpg"),
    219,
    240,
);
static SCENE_HIGH_ALTITUDE_SEATBELT: SceneBundle = SceneBundle {
    id: "high_altitude_seatbelt",
    panorama: &HIGH_ALTITUDE_SEATBELT_PANO,
    target: &HIGH_ALTITUDE_SEATBELT_TARGET,
    target_box: PixelRect {
        left: 143,
        top: 40,
        right: 399,
        bottom: 321,
    },
    cap_face: None,
    cap_face_box: None,
    lib_face: None,
    plate: None,
    plate_box: None,
    structure: None,
};

static HOLE_PROTECTION_BAR_PANO: PhotoAsset = PhotoAsset::new(
    "hole_protection_bar_pano.jpg",
    include_bytes!("../assets/events/hole_protection_bar_pano.jpg"),
    512,
    332,
);
static HOLE_PROTECTION_BAR_TARGET: PhotoAsset = PhotoAsset::new(
    "hole_protection_bar_target.jpg",
    include_bytes!("../assets/events/hole_protection_bar_target.jpg"),
    234,
    240,
);
static SCENE_HOLE_PROTECTION_BAR: SceneBundle = SceneBundle {
    id: "hole_protection_bar",
    panorama: &HOLE_PROTECTION_BAR_PANO,
    target: &HOLE_PROTECTION_BAR_TARGET,
    target_box: PixelRect {
        left: 256,
        top: 50,
        right: 492,
        bottom: 292,
    },
    cap_face: None,
    cap_face_box: None,
    lib_face: None,
    plate: None,
    plate_box: None,
    structure: None,
};

static ILLEGAL_LANE_CHANGE_PANO: PhotoAsset = PhotoAsset::new(
    "illegal_lane_change_pano.jpg",
    include_bytes!("../assets/events/illegal_lane_change_pano.jpg"),
    500,
    241,
);
static ILLEGAL_LANE_CHANGE_TARGET: PhotoAsset = PhotoAsset::new(
    "illegal_lane_change_target.jpg",
    include_bytes!("../assets/events/illegal_lane_change_target.jpg"),
    240,
    109,
);
static SCENE_ILLEGAL_LANE_CHANGE: SceneBundle = SceneBundle {
    id: "illegal_lane_change",
    panorama: &ILLEGAL_LANE_CHANGE_PANO,
    target: &ILLEGAL_LANE_CHANGE_TARGET,
    target_box: PixelRect {
        left: 25,
        top: 108,
        right: 275,
        bottom: 222,
    },
    cap_face: None,
    cap_face_box: None,
    lib_face: None,
    plate: None,
    plate_box: None,
    structure: None,
};

static INTRUSION_PANO: PhotoAsset = PhotoAsset::new(
    "intrusion_pano.jpg",
    include_bytes!("../assets/events/intrusion_pano.jpg"),
    512,
    342,
);
static INTRUSION_TARGET: PhotoAsset = PhotoAsset::new(
    "intrusion_target.jpg",
    include_bytes!("../assets/events/intrusion_target.jpg"),
    240,
    120,
);
static SCENE_INTRUSION: SceneBundle = SceneBundle {
    id: "intrusion",
    panorama: &INTRUSION_PANO,
    target: &INTRUSION_TARGET,
    target_box: PixelRect {
        left: 51,
        top: 120,
        right: 461,
        bottom: 325,
    },
    cap_face: None,
    cap_face_box: None,
    lib_face: None,
    plate: None,
    plate_box: None,
    structure: None,
};

static KITCHEN_CLOTHING_PANO: PhotoAsset = PhotoAsset::new(
    "kitchen_clothing_pano.jpg",
    include_bytes!("../assets/events/kitchen_clothing_pano.jpg"),
    512,
    341,
);
static KITCHEN_CLOTHING_TARGET: PhotoAsset = PhotoAsset::new(
    "kitchen_clothing_target.jpg",
    include_bytes!("../assets/events/kitchen_clothing_target.jpg"),
    189,
    184,
);
static SCENE_KITCHEN_CLOTHING: SceneBundle = SceneBundle {
    id: "kitchen_clothing",
    panorama: &KITCHEN_CLOTHING_PANO,
    target: &KITCHEN_CLOTHING_TARGET,
    target_box: PixelRect {
        left: 282,
        top: 7,
        right: 471,
        bottom: 191,
    },
    cap_face: None,
    cap_face_box: None,
    lib_face: None,
    plate: None,
    plate_box: None,
    structure: None,
};

static KITCHEN_UNRELATED_PANO: PhotoAsset = PhotoAsset::new(
    "kitchen_unrelated_pano.jpg",
    include_bytes!("../assets/events/kitchen_unrelated_pano.jpg"),
    512,
    341,
);
static KITCHEN_UNRELATED_TARGET: PhotoAsset = PhotoAsset::new(
    "kitchen_unrelated_target.jpg",
    include_bytes!("../assets/events/kitchen_unrelated_target.jpg"),
    205,
    225,
);
static SCENE_KITCHEN_UNRELATED: SceneBundle = SceneBundle {
    id: "kitchen_unrelated",
    panorama: &KITCHEN_UNRELATED_PANO,
    target: &KITCHEN_UNRELATED_TARGET,
    target_box: PixelRect {
        left: 246,
        top: 102,
        right: 451,
        bottom: 327,
    },
    cap_face: None,
    cap_face_box: None,
    lib_face: None,
    plate: None,
    plate_box: None,
    structure: None,
};

static LEAVE_POST_PANO: PhotoAsset = PhotoAsset::new(
    "leave_post_pano.jpg",
    include_bytes!("../assets/events/leave_post_pano.jpg"),
    512,
    370,
);
static LEAVE_POST_TARGET: PhotoAsset = PhotoAsset::new(
    "leave_post_target.jpg",
    include_bytes!("../assets/events/leave_post_target.jpg"),
    240,
    174,
);
static SCENE_LEAVE_POST: SceneBundle = SceneBundle {
    id: "leave_post",
    panorama: &LEAVE_POST_PANO,
    target: &LEAVE_POST_TARGET,
    target_box: PixelRect {
        left: 77,
        top: 44,
        right: 486,
        bottom: 340,
    },
    cap_face: None,
    cap_face_box: None,
    lib_face: None,
    plate: None,
    plate_box: None,
    structure: None,
};

static LINE_CROSSING_PANO: PhotoAsset = PhotoAsset::new(
    "line_crossing_pano.jpg",
    include_bytes!("../assets/events/line_crossing_pano.jpg"),
    500,
    296,
);
static LINE_CROSSING_TARGET: PhotoAsset = PhotoAsset::new(
    "line_crossing_target.jpg",
    include_bytes!("../assets/events/line_crossing_target.jpg"),
    135,
    201,
);
static SCENE_LINE_CROSSING: SceneBundle = SceneBundle {
    id: "line_crossing",
    panorama: &LINE_CROSSING_PANO,
    target: &LINE_CROSSING_TARGET,
    target_box: PixelRect {
        left: 175,
        top: 36,
        right: 310,
        bottom: 237,
    },
    cap_face: None,
    cap_face_box: None,
    lib_face: None,
    plate: None,
    plate_box: None,
    structure: None,
};

static MANHOLE_COVER_PANO: PhotoAsset = PhotoAsset::new(
    "manhole_cover_pano.jpg",
    include_bytes!("../assets/events/manhole_cover_pano.jpg"),
    512,
    341,
);
static MANHOLE_COVER_TARGET: PhotoAsset = PhotoAsset::new(
    "manhole_cover_target.jpg",
    include_bytes!("../assets/events/manhole_cover_target.jpg"),
    240,
    212,
);
static SCENE_MANHOLE_COVER: SceneBundle = SceneBundle {
    id: "manhole_cover",
    panorama: &MANHOLE_COVER_PANO,
    target: &MANHOLE_COVER_TARGET,
    target_box: PixelRect {
        left: 82,
        top: 20,
        right: 430,
        bottom: 327,
    },
    cap_face: None,
    cap_face_box: None,
    lib_face: None,
    plate: None,
    plate_box: None,
    structure: None,
};

static MOUSE_INFESTATION_PANO: PhotoAsset = PhotoAsset::new(
    "mouse_infestation_pano.jpg",
    include_bytes!("../assets/events/mouse_infestation_pano.jpg"),
    500,
    333,
);
static MOUSE_INFESTATION_TARGET: PhotoAsset = PhotoAsset::new(
    "mouse_infestation_target.jpg",
    include_bytes!("../assets/events/mouse_infestation_target.jpg"),
    240,
    172,
);
static SCENE_MOUSE_INFESTATION: SceneBundle = SceneBundle {
    id: "mouse_infestation",
    panorama: &MOUSE_INFESTATION_PANO,
    target: &MOUSE_INFESTATION_TARGET,
    target_box: PixelRect {
        left: 30,
        top: 20,
        right: 440,
        bottom: 313,
    },
    cap_face: None,
    cap_face_box: None,
    lib_face: None,
    plate: None,
    plate_box: None,
    structure: None,
};

static NO_REFLECTIVE_VEST_PANO: PhotoAsset = PhotoAsset::new(
    "no_reflective_vest_pano.jpg",
    include_bytes!("../assets/events/no_reflective_vest_pano.jpg"),
    512,
    415,
);
static NO_REFLECTIVE_VEST_TARGET: PhotoAsset = PhotoAsset::new(
    "no_reflective_vest_target.jpg",
    include_bytes!("../assets/events/no_reflective_vest_target.jpg"),
    240,
    173,
);
static SCENE_NO_REFLECTIVE_VEST: SceneBundle = SceneBundle {
    id: "no_reflective_vest",
    panorama: &NO_REFLECTIVE_VEST_PANO,
    target: &NO_REFLECTIVE_VEST_TARGET,
    target_box: PixelRect {
        left: 51,
        top: 91,
        right: 471,
        bottom: 394,
    },
    cap_face: None,
    cap_face_box: None,
    lib_face: None,
    plate: None,
    plate_box: None,
    structure: None,
};

static NON_MOTOR_INTRUSION_PANO: PhotoAsset = PhotoAsset::new(
    "non_motor_intrusion_pano.jpg",
    include_bytes!("../assets/events/non_motor_intrusion_pano.jpg"),
    512,
    445,
);
static NON_MOTOR_INTRUSION_TARGET: PhotoAsset = PhotoAsset::new(
    "non_motor_intrusion_target.jpg",
    include_bytes!("../assets/events/non_motor_intrusion_target.jpg"),
    205,
    240,
);
static SCENE_NON_MOTOR_INTRUSION: SceneBundle = SceneBundle {
    id: "non_motor_intrusion",
    panorama: &NON_MOTOR_INTRUSION_PANO,
    target: &NON_MOTOR_INTRUSION_TARGET,
    target_box: PixelRect {
        left: 82,
        top: 116,
        right: 348,
        bottom: 427,
    },
    cap_face: None,
    cap_face_box: None,
    lib_face: None,
    plate: None,
    plate_box: None,
    structure: None,
};

static OBJECT_REMOVAL_PANO: PhotoAsset = PhotoAsset::new(
    "object_removal_pano.jpg",
    include_bytes!("../assets/events/object_removal_pano.jpg"),
    512,
    340,
);
static OBJECT_REMOVAL_TARGET: PhotoAsset = PhotoAsset::new(
    "object_removal_target.jpg",
    include_bytes!("../assets/events/object_removal_target.jpg"),
    231,
    221,
);
static SCENE_OBJECT_REMOVAL: SceneBundle = SceneBundle {
    id: "object_removal",
    panorama: &OBJECT_REMOVAL_PANO,
    target: &OBJECT_REMOVAL_TARGET,
    target_box: PixelRect {
        left: 179,
        top: 102,
        right: 410,
        bottom: 323,
    },
    cap_face: None,
    cap_face_box: None,
    lib_face: None,
    plate: None,
    plate_box: None,
    structure: None,
};

static OCCLUSION_PANO: PhotoAsset = PhotoAsset::new(
    "occlusion_pano.jpg",
    include_bytes!("../assets/events/occlusion_pano.jpg"),
    512,
    455,
);
static OCCLUSION_TARGET: PhotoAsset = PhotoAsset::new(
    "occlusion_target.jpg",
    include_bytes!("../assets/events/occlusion_target.jpg"),
    193,
    240,
);
static SCENE_OCCLUSION: SceneBundle = SceneBundle {
    id: "occlusion",
    panorama: &OCCLUSION_PANO,
    target: &OCCLUSION_TARGET,
    target_box: PixelRect {
        left: 128,
        top: 68,
        right: 384,
        bottom: 387,
    },
    cap_face: None,
    cap_face_box: None,
    lib_face: None,
    plate: None,
    plate_box: None,
    structure: None,
};

static OPEN_FLAME_PANO: PhotoAsset = PhotoAsset::new(
    "open_flame_pano.jpg",
    include_bytes!("../assets/events/open_flame_pano.jpg"),
    512,
    384,
);
static OPEN_FLAME_TARGET: PhotoAsset = PhotoAsset::new(
    "open_flame_target.jpg",
    include_bytes!("../assets/events/open_flame_target.jpg"),
    240,
    213,
);
static SCENE_OPEN_FLAME: SceneBundle = SceneBundle {
    id: "open_flame",
    panorama: &OPEN_FLAME_PANO,
    target: &OPEN_FLAME_TARGET,
    target_box: PixelRect {
        left: 123,
        top: 108,
        right: 399,
        bottom: 353,
    },
    cap_face: None,
    cap_face_box: None,
    lib_face: None,
    plate: None,
    plate_box: None,
    structure: None,
};

static PACKAGE_ZONE_PANO: PhotoAsset = PhotoAsset::new(
    "package_zone_pano.jpg",
    include_bytes!("../assets/events/package_zone_pano.jpg"),
    512,
    341,
);
static PACKAGE_ZONE_TARGET: PhotoAsset = PhotoAsset::new(
    "package_zone_target.jpg",
    include_bytes!("../assets/events/package_zone_target.jpg"),
    240,
    146,
);
static SCENE_PACKAGE_ZONE: SceneBundle = SceneBundle {
    id: "package_zone",
    panorama: &PACKAGE_ZONE_PANO,
    target: &PACKAGE_ZONE_TARGET,
    target_box: PixelRect {
        left: 31,
        top: 48,
        right: 481,
        bottom: 321,
    },
    cap_face: None,
    cap_face_box: None,
    lib_face: None,
    plate: None,
    plate_box: None,
    structure: None,
};

static PARKING_DETECT_PANO: PhotoAsset = PhotoAsset::new(
    "parking_detect_pano.jpg",
    include_bytes!("../assets/events/parking_detect_pano.jpg"),
    512,
    342,
);
static PARKING_DETECT_TARGET: PhotoAsset = PhotoAsset::new(
    "parking_detect_target.jpg",
    include_bytes!("../assets/events/parking_detect_target.jpg"),
    174,
    117,
);
static PARKING_DETECT_PLATE: PhotoAsset = PhotoAsset::new(
    "parking_detect_plate.jpg",
    include_bytes!("../assets/events/parking_detect_plate.jpg"),
    51,
    23,
);
static SCENE_PARKING_DETECT: SceneBundle = SceneBundle {
    id: "parking_detect",
    panorama: &PARKING_DETECT_PANO,
    target: &PARKING_DETECT_TARGET,
    target_box: PixelRect {
        left: 297,
        top: 116,
        right: 471,
        bottom: 233,
    },
    cap_face: None,
    cap_face_box: None,
    lib_face: None,
    plate: Some(&PARKING_DETECT_PLATE),
    plate_box: Some(PixelRect {
        left: 389,
        top: 192,
        right: 440,
        bottom: 215,
    }),
    structure: None,
};

static PERSON_FALL_PANO: PhotoAsset = PhotoAsset::new(
    "person_fall_pano.jpg",
    include_bytes!("../assets/events/person_fall_pano.jpg"),
    512,
    340,
);
static PERSON_FALL_TARGET: PhotoAsset = PhotoAsset::new(
    "person_fall_target.jpg",
    include_bytes!("../assets/events/person_fall_target.jpg"),
    240,
    150,
);
static SCENE_PERSON_FALL: SceneBundle = SceneBundle {
    id: "person_fall",
    panorama: &PERSON_FALL_PANO,
    target: &PERSON_FALL_TARGET,
    target_box: PixelRect {
        left: 128,
        top: 129,
        right: 389,
        bottom: 292,
    },
    cap_face: None,
    cap_face_box: None,
    lib_face: None,
    plate: None,
    plate_box: None,
    structure: None,
};

static PET_RECOGNITION_PANO: PhotoAsset = PhotoAsset::new(
    "pet_recognition_pano.jpg",
    include_bytes!("../assets/events/pet_recognition_pano.jpg"),
    512,
    341,
);
static PET_RECOGNITION_TARGET: PhotoAsset = PhotoAsset::new(
    "pet_recognition_target.jpg",
    include_bytes!("../assets/events/pet_recognition_target.jpg"),
    240,
    224,
);
static SCENE_PET_RECOGNITION: SceneBundle = SceneBundle {
    id: "pet_recognition",
    panorama: &PET_RECOGNITION_PANO,
    target: &PET_RECOGNITION_TARGET,
    target_box: PixelRect {
        left: 133,
        top: 41,
        right: 440,
        bottom: 327,
    },
    cap_face: None,
    cap_face_box: None,
    lib_face: None,
    plate: None,
    plate_box: None,
    structure: None,
};

static PHONE_USAGE_PANO: PhotoAsset = PhotoAsset::new(
    "phone_usage_pano.jpg",
    include_bytes!("../assets/events/phone_usage_pano.jpg"),
    512,
    341,
);
static PHONE_USAGE_TARGET: PhotoAsset = PhotoAsset::new(
    "phone_usage_target.jpg",
    include_bytes!("../assets/events/phone_usage_target.jpg"),
    123,
    239,
);
static SCENE_PHONE_USAGE: SceneBundle = SceneBundle {
    id: "phone_usage",
    panorama: &PHONE_USAGE_PANO,
    target: &PHONE_USAGE_TARGET,
    target_box: PixelRect {
        left: 102,
        top: 75,
        right: 225,
        bottom: 314,
    },
    cap_face: None,
    cap_face_box: None,
    lib_face: None,
    plate: None,
    plate_box: None,
    structure: None,
};

static PLATE_RECOGNITION_PANO: PhotoAsset = PhotoAsset::new(
    "plate_recognition_pano.jpg",
    include_bytes!("../assets/events/plate_recognition_pano.jpg"),
    512,
    341,
);
static PLATE_RECOGNITION_TARGET: PhotoAsset = PhotoAsset::new(
    "plate_recognition_target.jpg",
    include_bytes!("../assets/events/plate_recognition_target.jpg"),
    240,
    129,
);
static PLATE_RECOGNITION_PLATE: PhotoAsset = PhotoAsset::new(
    "plate_recognition_plate.jpg",
    include_bytes!("../assets/events/plate_recognition_plate.jpg"),
    92,
    44,
);
static SCENE_PLATE_RECOGNITION: SceneBundle = SceneBundle {
    id: "plate_recognition",
    panorama: &PLATE_RECOGNITION_PANO,
    target: &PLATE_RECOGNITION_TARGET,
    target_box: PixelRect {
        left: 41,
        top: 75,
        right: 471,
        bottom: 307,
    },
    cap_face: None,
    cap_face_box: None,
    lib_face: None,
    plate: Some(&PLATE_RECOGNITION_PLATE),
    plate_box: Some(PixelRect {
        left: 379,
        top: 225,
        right: 471,
        bottom: 269,
    }),
    structure: None,
};

static QUEUE_CROWDING_PANO: PhotoAsset = PhotoAsset::new(
    "queue_crowding_pano.jpg",
    include_bytes!("../assets/events/queue_crowding_pano.jpg"),
    512,
    343,
);
static QUEUE_CROWDING_TARGET: PhotoAsset = PhotoAsset::new(
    "queue_crowding_target.jpg",
    include_bytes!("../assets/events/queue_crowding_target.jpg"),
    240,
    140,
);
static SCENE_QUEUE_CROWDING: SceneBundle = SceneBundle {
    id: "queue_crowding",
    panorama: &QUEUE_CROWDING_PANO,
    target: &QUEUE_CROWDING_TARGET,
    target_box: PixelRect {
        left: 51,
        top: 96,
        right: 451,
        bottom: 329,
    },
    cap_face: None,
    cap_face_box: None,
    lib_face: None,
    plate: None,
    plate_box: None,
    structure: None,
};

static REGION_STAY_PANO: PhotoAsset = PhotoAsset::new(
    "region_stay_pano.jpg",
    include_bytes!("../assets/events/region_stay_pano.jpg"),
    512,
    325,
);
static REGION_STAY_TARGET: PhotoAsset = PhotoAsset::new(
    "region_stay_target.jpg",
    include_bytes!("../assets/events/region_stay_target.jpg"),
    132,
    240,
);
static SCENE_REGION_STAY: SceneBundle = SceneBundle {
    id: "region_stay",
    panorama: &REGION_STAY_PANO,
    target: &REGION_STAY_TARGET,
    target_box: PixelRect {
        left: 174,
        top: 52,
        right: 317,
        bottom: 312,
    },
    cap_face: None,
    cap_face_box: None,
    lib_face: None,
    plate: None,
    plate_box: None,
    structure: None,
};

static REVERSE_DIRECTION_PANO: PhotoAsset = PhotoAsset::new(
    "reverse_direction_pano.jpg",
    include_bytes!("../assets/events/reverse_direction_pano.jpg"),
    500,
    332,
);
static REVERSE_DIRECTION_TARGET: PhotoAsset = PhotoAsset::new(
    "reverse_direction_target.jpg",
    include_bytes!("../assets/events/reverse_direction_target.jpg"),
    180,
    146,
);
static SCENE_REVERSE_DIRECTION: SceneBundle = SceneBundle {
    id: "reverse_direction",
    panorama: &REVERSE_DIRECTION_PANO,
    target: &REVERSE_DIRECTION_TARGET,
    target_box: PixelRect {
        left: 260,
        top: 159,
        right: 440,
        bottom: 305,
    },
    cap_face: None,
    cap_face_box: None,
    lib_face: None,
    plate: None,
    plate_box: None,
    structure: None,
};

static ROAD_PONDING_PANO: PhotoAsset = PhotoAsset::new(
    "road_ponding_pano.jpg",
    include_bytes!("../assets/events/road_ponding_pano.jpg"),
    512,
    384,
);
static ROAD_PONDING_TARGET: PhotoAsset = PhotoAsset::new(
    "road_ponding_target.jpg",
    include_bytes!("../assets/events/road_ponding_target.jpg"),
    240,
    180,
);
static SCENE_ROAD_PONDING: SceneBundle = SceneBundle {
    id: "road_ponding",
    panorama: &ROAD_PONDING_PANO,
    target: &ROAD_PONDING_TARGET,
    target_box: PixelRect {
        left: 123,
        top: 161,
        right: 389,
        bottom: 361,
    },
    cap_face: None,
    cap_face_box: None,
    lib_face: None,
    plate: None,
    plate_box: None,
    structure: None,
};

static ROOFTOP_STAY_PANO: PhotoAsset = PhotoAsset::new(
    "rooftop_stay_pano.jpg",
    include_bytes!("../assets/events/rooftop_stay_pano.jpg"),
    512,
    340,
);
static ROOFTOP_STAY_TARGET: PhotoAsset = PhotoAsset::new(
    "rooftop_stay_target.jpg",
    include_bytes!("../assets/events/rooftop_stay_target.jpg"),
    205,
    235,
);
static SCENE_ROOFTOP_STAY: SceneBundle = SceneBundle {
    id: "rooftop_stay",
    panorama: &ROOFTOP_STAY_PANO,
    target: &ROOFTOP_STAY_TARGET,
    target_box: PixelRect {
        left: 143,
        top: 88,
        right: 348,
        bottom: 323,
    },
    cap_face: None,
    cap_face_box: None,
    lib_face: None,
    plate: None,
    plate_box: None,
    structure: None,
};

static RUNNING_PANO: PhotoAsset = PhotoAsset::new(
    "running_pano.jpg",
    include_bytes!("../assets/events/running_pano.jpg"),
    512,
    341,
);
static RUNNING_TARGET: PhotoAsset = PhotoAsset::new(
    "running_target.jpg",
    include_bytes!("../assets/events/running_target.jpg"),
    82,
    123,
);
static SCENE_RUNNING: SceneBundle = SceneBundle {
    id: "running",
    panorama: &RUNNING_PANO,
    target: &RUNNING_TARGET,
    target_box: PixelRect {
        left: 215,
        top: 123,
        right: 297,
        bottom: 246,
    },
    cap_face: None,
    cap_face_box: None,
    lib_face: None,
    plate: None,
    plate_box: None,
    structure: None,
};

static SHELF_PLACEMENT_PANO: PhotoAsset = PhotoAsset::new(
    "shelf_placement_pano.jpg",
    include_bytes!("../assets/events/shelf_placement_pano.jpg"),
    512,
    337,
);
static SHELF_PLACEMENT_TARGET: PhotoAsset = PhotoAsset::new(
    "shelf_placement_target.jpg",
    include_bytes!("../assets/events/shelf_placement_target.jpg"),
    240,
    158,
);
static SCENE_SHELF_PLACEMENT: SceneBundle = SceneBundle {
    id: "shelf_placement",
    panorama: &SHELF_PLACEMENT_PANO,
    target: &SHELF_PLACEMENT_TARGET,
    target_box: PixelRect {
        left: 41,
        top: 27,
        right: 471,
        bottom: 310,
    },
    cap_face: None,
    cap_face_box: None,
    lib_face: None,
    plate: None,
    plate_box: None,
    structure: None,
};

static SLEEP_ON_DUTY_PANO: PhotoAsset = PhotoAsset::new(
    "sleep_on_duty_pano.jpg",
    include_bytes!("../assets/events/sleep_on_duty_pano.jpg"),
    500,
    332,
);
static SLEEP_ON_DUTY_TARGET: PhotoAsset = PhotoAsset::new(
    "sleep_on_duty_target.jpg",
    include_bytes!("../assets/events/sleep_on_duty_target.jpg"),
    240,
    186,
);
static SCENE_SLEEP_ON_DUTY: SceneBundle = SceneBundle {
    id: "sleep_on_duty",
    panorama: &SLEEP_ON_DUTY_PANO,
    target: &SLEEP_ON_DUTY_TARGET,
    target_box: PixelRect {
        left: 170,
        top: 73,
        right: 470,
        bottom: 305,
    },
    cap_face: None,
    cap_face_box: None,
    lib_face: None,
    plate: None,
    plate_box: None,
    structure: None,
};

static SMOKE_FIRE_PANO: PhotoAsset = PhotoAsset::new(
    "smoke_fire_pano.jpg",
    include_bytes!("../assets/events/smoke_fire_pano.jpg"),
    512,
    332,
);
static SMOKE_FIRE_TARGET: PhotoAsset = PhotoAsset::new(
    "smoke_fire_target.jpg",
    include_bytes!("../assets/events/smoke_fire_target.jpg"),
    240,
    196,
);
static SCENE_SMOKE_FIRE: SceneBundle = SceneBundle {
    id: "smoke_fire",
    panorama: &SMOKE_FIRE_PANO,
    target: &SMOKE_FIRE_TARGET,
    target_box: PixelRect {
        left: 230,
        top: 83,
        right: 502,
        bottom: 305,
    },
    cap_face: None,
    cap_face_box: None,
    lib_face: None,
    plate: None,
    plate_box: None,
    structure: None,
};

static SMOKING_PANO: PhotoAsset = PhotoAsset::new(
    "smoking_pano.jpg",
    include_bytes!("../assets/events/smoking_pano.jpg"),
    500,
    333,
);
static SMOKING_TARGET: PhotoAsset = PhotoAsset::new(
    "smoking_target.jpg",
    include_bytes!("../assets/events/smoking_target.jpg"),
    240,
    225,
);
static SCENE_SMOKING: SceneBundle = SceneBundle {
    id: "smoking",
    panorama: &SMOKING_PANO,
    target: &SMOKING_TARGET,
    target_box: PixelRect {
        left: 110,
        top: 20,
        right: 430,
        bottom: 320,
    },
    cap_face: None,
    cap_face_box: None,
    lib_face: None,
    plate: None,
    plate_box: None,
    structure: None,
};

static SOCIAL_RELATIONSHIP_PANO: PhotoAsset = PhotoAsset::new(
    "social_relationship_pano.jpg",
    include_bytes!("../assets/events/social_relationship_pano.jpg"),
    512,
    341,
);
static SOCIAL_RELATIONSHIP_TARGET: PhotoAsset = PhotoAsset::new(
    "social_relationship_target.jpg",
    include_bytes!("../assets/events/social_relationship_target.jpg"),
    240,
    190,
);
static SCENE_SOCIAL_RELATIONSHIP: SceneBundle = SceneBundle {
    id: "social_relationship",
    panorama: &SOCIAL_RELATIONSHIP_PANO,
    target: &SOCIAL_RELATIONSHIP_TARGET,
    target_box: PixelRect {
        left: 72,
        top: 34,
        right: 451,
        bottom: 334,
    },
    cap_face: None,
    cap_face_box: None,
    lib_face: None,
    plate: None,
    plate_box: None,
    structure: None,
};

static STAY_LOITERING_PANO: PhotoAsset = PhotoAsset::new(
    "stay_loitering_pano.jpg",
    include_bytes!("../assets/events/stay_loitering_pano.jpg"),
    512,
    341,
);
static STAY_LOITERING_TARGET: PhotoAsset = PhotoAsset::new(
    "stay_loitering_target.jpg",
    include_bytes!("../assets/events/stay_loitering_target.jpg"),
    108,
    140,
);
static SCENE_STAY_LOITERING: SceneBundle = SceneBundle {
    id: "stay_loitering",
    panorama: &STAY_LOITERING_PANO,
    target: &STAY_LOITERING_TARGET,
    target_box: PixelRect {
        left: 179,
        top: 48,
        right: 287,
        bottom: 188,
    },
    cap_face: None,
    cap_face_box: None,
    lib_face: None,
    plate: None,
    plate_box: None,
    structure: None,
};

static STORAGE_SLOT_GOODS_PANO: PhotoAsset = PhotoAsset::new(
    "storage_slot_goods_pano.jpg",
    include_bytes!("../assets/events/storage_slot_goods_pano.jpg"),
    512,
    344,
);
static STORAGE_SLOT_GOODS_TARGET: PhotoAsset = PhotoAsset::new(
    "storage_slot_goods_target.jpg",
    include_bytes!("../assets/events/storage_slot_goods_target.jpg"),
    240,
    131,
);
static SCENE_STORAGE_SLOT_GOODS: SceneBundle = SceneBundle {
    id: "storage_slot_goods",
    panorama: &STORAGE_SLOT_GOODS_PANO,
    target: &STORAGE_SLOT_GOODS_TARGET,
    target_box: PixelRect {
        left: 51,
        top: 86,
        right: 461,
        bottom: 310,
    },
    cap_face: None,
    cap_face_box: None,
    lib_face: None,
    plate: None,
    plate_box: None,
    structure: None,
};

static STRUCTURE_STREET_PANO: PhotoAsset = PhotoAsset::new(
    "structure_street_pano.jpg",
    include_bytes!("../assets/events/structure_street_pano.jpg"),
    500,
    375,
);
static STRUCTURE_STREET_TARGET: PhotoAsset = PhotoAsset::new(
    "structure_street_target.jpg",
    include_bytes!("../assets/events/structure_street_target.jpg"),
    240,
    141,
);
static STRUCTURE_STREET_FACE: PhotoAsset = PhotoAsset::new(
    "structure_street_face.jpg",
    include_bytes!("../assets/events/structure_street_face.jpg"),
    50,
    49,
);
static STRUCTURE_STREET_PERSON: PhotoAsset = PhotoAsset::new(
    "structure_street_person.jpg",
    include_bytes!("../assets/events/structure_street_person.jpg"),
    80,
    82,
);
static STRUCTURE_STREET_PLATE: PhotoAsset = PhotoAsset::new(
    "structure_street_plate.jpg",
    include_bytes!("../assets/events/structure_street_plate.jpg"),
    210,
    56,
);
static STRUCTURE_STREET_VEHICLE: PhotoAsset = PhotoAsset::new(
    "structure_street_vehicle.jpg",
    include_bytes!("../assets/events/structure_street_vehicle.jpg"),
    220,
    111,
);
static STRUCTURE_STREET_PARTS: StructureAssets = StructureAssets {
    face: &STRUCTURE_STREET_FACE,
    face_box: PixelRect {
        left: 70,
        top: 0,
        right: 120,
        bottom: 49,
    },
    person: &STRUCTURE_STREET_PERSON,
    person_box: PixelRect {
        left: 60,
        top: 0,
        right: 140,
        bottom: 82,
    },
    vehicle: &STRUCTURE_STREET_VEHICLE,
    vehicle_box: PixelRect {
        left: 20,
        top: 60,
        right: 480,
        bottom: 292,
    },
    plate: &STRUCTURE_STREET_PLATE,
    plate_box: PixelRect {
        left: 125,
        top: 165,
        right: 335,
        bottom: 221,
    },
};
static SCENE_STRUCTURE_STREET: SceneBundle = SceneBundle {
    id: "structure_street",
    panorama: &STRUCTURE_STREET_PANO,
    target: &STRUCTURE_STREET_TARGET,
    target_box: PixelRect {
        left: 20,
        top: 60,
        right: 480,
        bottom: 330,
    },
    cap_face: None,
    cap_face_box: None,
    lib_face: None,
    plate: Some(&STRUCTURE_STREET_PLATE),
    plate_box: Some(PixelRect {
        left: 125,
        top: 165,
        right: 335,
        bottom: 221,
    }),
    structure: Some(&STRUCTURE_STREET_PARTS),
};

static TELEPHONING_PANO: PhotoAsset = PhotoAsset::new(
    "telephoning_pano.jpg",
    include_bytes!("../assets/events/telephoning_pano.jpg"),
    512,
    341,
);
static TELEPHONING_TARGET: PhotoAsset = PhotoAsset::new(
    "telephoning_target.jpg",
    include_bytes!("../assets/events/telephoning_target.jpg"),
    209,
    240,
);
static SCENE_TELEPHONING: SceneBundle = SceneBundle {
    id: "telephoning",
    panorama: &TELEPHONING_PANO,
    target: &TELEPHONING_TARGET,
    target_box: PixelRect {
        left: 143,
        top: 41,
        right: 389,
        bottom: 324,
    },
    cap_face: None,
    cap_face_box: None,
    lib_face: None,
    plate: None,
    plate_box: None,
    structure: None,
};

static TEMPERATURE_PANO: PhotoAsset = PhotoAsset::new(
    "temperature_pano.jpg",
    include_bytes!("../assets/events/temperature_pano.jpg"),
    512,
    341,
);
static TEMPERATURE_TARGET: PhotoAsset = PhotoAsset::new(
    "temperature_target.jpg",
    include_bytes!("../assets/events/temperature_target.jpg"),
    240,
    177,
);
static SCENE_TEMPERATURE: SceneBundle = SceneBundle {
    id: "temperature",
    panorama: &TEMPERATURE_PANO,
    target: &TEMPERATURE_TARGET,
    target_box: PixelRect {
        left: 51,
        top: 41,
        right: 435,
        bottom: 324,
    },
    cap_face: None,
    cap_face_box: None,
    lib_face: None,
    plate: None,
    plate_box: None,
    structure: None,
};

static TRAFFIC_CONGESTION_PANO: PhotoAsset = PhotoAsset::new(
    "traffic_congestion_pano.jpg",
    include_bytes!("../assets/events/traffic_congestion_pano.jpg"),
    512,
    425,
);
static TRAFFIC_CONGESTION_TARGET: PhotoAsset = PhotoAsset::new(
    "traffic_congestion_target.jpg",
    include_bytes!("../assets/events/traffic_congestion_target.jpg"),
    240,
    166,
);
static TRAFFIC_CONGESTION_PLATE: PhotoAsset = PhotoAsset::new(
    "traffic_congestion_plate.jpg",
    include_bytes!("../assets/events/traffic_congestion_plate.jpg"),
    123,
    60,
);
static SCENE_TRAFFIC_CONGESTION: SceneBundle = SceneBundle {
    id: "traffic_congestion",
    panorama: &TRAFFIC_CONGESTION_PANO,
    target: &TRAFFIC_CONGESTION_TARGET,
    target_box: PixelRect {
        left: 77,
        top: 149,
        right: 451,
        bottom: 408,
    },
    cap_face: None,
    cap_face_box: None,
    lib_face: None,
    plate: Some(&TRAFFIC_CONGESTION_PLATE),
    plate_box: Some(PixelRect {
        left: 328,
        top: 246,
        right: 451,
        bottom: 306,
    }),
    structure: None,
};

static UNATTENDED_OBJECT_PANO: PhotoAsset = PhotoAsset::new(
    "unattended_object_pano.jpg",
    include_bytes!("../assets/events/unattended_object_pano.jpg"),
    512,
    341,
);
static UNATTENDED_OBJECT_TARGET: PhotoAsset = PhotoAsset::new(
    "unattended_object_target.jpg",
    include_bytes!("../assets/events/unattended_object_target.jpg"),
    240,
    174,
);
static SCENE_UNATTENDED_OBJECT: SceneBundle = SceneBundle {
    id: "unattended_object",
    panorama: &UNATTENDED_OBJECT_PANO,
    target: &UNATTENDED_OBJECT_TARGET,
    target_box: PixelRect {
        left: 26,
        top: 27,
        right: 435,
        bottom: 324,
    },
    cap_face: None,
    cap_face_box: None,
    lib_face: None,
    plate: None,
    plate_box: None,
    structure: None,
};

static WORK_CLOTHES_PANO: PhotoAsset = PhotoAsset::new(
    "work_clothes_pano.jpg",
    include_bytes!("../assets/events/work_clothes_pano.jpg"),
    512,
    341,
);
static WORK_CLOTHES_TARGET: PhotoAsset = PhotoAsset::new(
    "work_clothes_target.jpg",
    include_bytes!("../assets/events/work_clothes_target.jpg"),
    236,
    191,
);
static SCENE_WORK_CLOTHES: SceneBundle = SceneBundle {
    id: "work_clothes",
    panorama: &WORK_CLOTHES_PANO,
    target: &WORK_CLOTHES_TARGET,
    target_box: PixelRect {
        left: 10,
        top: 143,
        right: 246,
        bottom: 334,
    },
    cap_face: None,
    cap_face_box: None,
    lib_face: None,
    plate: None,
    plate_box: None,
    structure: None,
};

#[cfg_attr(not(test), allow(dead_code))]
pub(crate) const ALL_SCENES: &[&SceneBundle] = &[
    &SCENE_ACCESS_CONTROL_ABNORMAL,
    &SCENE_BAR_COUNTER_HYGIENE,
    &SCENE_BARE_SOIL,
    &SCENE_CAPTURE_PEOPLE,
    &SCENE_CHANNEL_OCCUPATION,
    &SCENE_CLIMB_DETECTION,
    &SCENE_CONSTRUCTION_OCCUPY_ROAD,
    &SCENE_CROWD_GATHERING,
    &SCENE_DAMAGE_DETECTION,
    &SCENE_DANGER_ZONE,
    &SCENE_EBIKE_ELEVATOR,
    &SCENE_EMERGENCY_LANE_OCCUPANCY,
    &SCENE_FACE_PERSON,
    &SCENE_FALLING_OBJECTS,
    &SCENE_FENCE_CLIMBING,
    &SCENE_FIGHT_DETECTION,
    &SCENE_FIRE_EQUIPMENT_ABNORMAL,
    &SCENE_FLOW_HEAT_STATISTICS,
    &SCENE_GARBAGE_EXPOSURE,
    &SCENE_GARBAGE_OVERFLOW,
    &SCENE_GENERAL_SURVEILLANCE,
    &SCENE_GOODS_MISPLACED,
    &SCENE_HELMET_MISSING,
    &SCENE_HIGH_ALTITUDE_SEATBELT,
    &SCENE_HOLE_PROTECTION_BAR,
    &SCENE_ILLEGAL_LANE_CHANGE,
    &SCENE_INTRUSION,
    &SCENE_KITCHEN_CLOTHING,
    &SCENE_KITCHEN_UNRELATED,
    &SCENE_LEAVE_POST,
    &SCENE_LINE_CROSSING,
    &SCENE_MANHOLE_COVER,
    &SCENE_MOUSE_INFESTATION,
    &SCENE_NO_REFLECTIVE_VEST,
    &SCENE_NON_MOTOR_INTRUSION,
    &SCENE_OBJECT_REMOVAL,
    &SCENE_OCCLUSION,
    &SCENE_OPEN_FLAME,
    &SCENE_PACKAGE_ZONE,
    &SCENE_PARKING_DETECT,
    &SCENE_PERSON_FALL,
    &SCENE_PET_RECOGNITION,
    &SCENE_PHONE_USAGE,
    &SCENE_PLATE_RECOGNITION,
    &SCENE_QUEUE_CROWDING,
    &SCENE_REGION_STAY,
    &SCENE_REVERSE_DIRECTION,
    &SCENE_ROAD_PONDING,
    &SCENE_ROOFTOP_STAY,
    &SCENE_RUNNING,
    &SCENE_SHELF_PLACEMENT,
    &SCENE_SLEEP_ON_DUTY,
    &SCENE_SMOKE_FIRE,
    &SCENE_SMOKING,
    &SCENE_SOCIAL_RELATIONSHIP,
    &SCENE_STAY_LOITERING,
    &SCENE_STORAGE_SLOT_GOODS,
    &SCENE_STRUCTURE_STREET,
    &SCENE_TELEPHONING,
    &SCENE_TEMPERATURE,
    &SCENE_TRAFFIC_CONGESTION,
    &SCENE_UNATTENDED_OBJECT,
    &SCENE_WORK_CLOTHES,
];

/// Real surveillance scene JPEG used by ONVIF `/snapshot`.
pub(crate) fn onvif_snapshot_jpeg() -> &'static [u8] {
    SCENE_GENERAL_SURVEILLANCE.panorama.bytes
}

/// Look up the real-photo scene bundle for a known ITC command code.
///
/// Returns `None` for image-less commands (device exceptions, classroom stats, channel status)
/// and unknown custom commands.
pub(crate) fn for_itc_command(command: u32) -> Option<&'static SceneBundle> {
    match command {
        0x1001 => Some(&SCENE_GENERAL_SURVEILLANCE),
        0x1002 => Some(&SCENE_OCCLUSION),
        0x1003 => Some(&SCENE_GENERAL_SURVEILLANCE),
        0x1004 => Some(&SCENE_GENERAL_SURVEILLANCE),
        0x1005 => Some(&SCENE_GENERAL_SURVEILLANCE),
        0x1006 => Some(&SCENE_GENERAL_SURVEILLANCE),
        0x1007 => Some(&SCENE_GENERAL_SURVEILLANCE),
        0x1008 => Some(&SCENE_GENERAL_SURVEILLANCE),
        0x2001 => Some(&SCENE_LINE_CROSSING),
        0x2002 => Some(&SCENE_INTRUSION),
        0x2003 => Some(&SCENE_INTRUSION),
        0x2004 => Some(&SCENE_INTRUSION),
        0x2005 => Some(&SCENE_OBJECT_REMOVAL),
        0x2006 => Some(&SCENE_UNATTENDED_OBJECT),
        0x2007 => Some(&SCENE_STAY_LOITERING),
        0x2008 => Some(&SCENE_DANGER_ZONE),
        0x2009 => Some(&SCENE_DANGER_ZONE),
        0x200A => Some(&SCENE_KITCHEN_UNRELATED),
        0x200B => Some(&SCENE_ACCESS_CONTROL_ABNORMAL),
        0x200C => Some(&SCENE_ROOFTOP_STAY),
        0x3001 => Some(&SCENE_FACE_PERSON),
        0x3002 => Some(&SCENE_FACE_PERSON),
        0x3003 => Some(&SCENE_CROWD_GATHERING),
        0x3004 => Some(&SCENE_STAY_LOITERING),
        0x3005 => Some(&SCENE_PERSON_FALL),
        0x3006 => Some(&SCENE_RUNNING),
        0x3007 => Some(&SCENE_FACE_PERSON),
        0x3008 => Some(&SCENE_PARKING_DETECT),
        0x3020 => Some(&SCENE_SLEEP_ON_DUTY),
        0x3021 => Some(&SCENE_LEAVE_POST),
        0x3022 => Some(&SCENE_SMOKING),
        0x3023 => Some(&SCENE_PHONE_USAGE),
        0x3024 => Some(&SCENE_HELMET_MISSING),
        0x3025 => Some(&SCENE_NO_REFLECTIVE_VEST),
        0x3026 => Some(&SCENE_SMOKE_FIRE),
        0x3027 => Some(&SCENE_PERSON_FALL),
        0x3028 => Some(&SCENE_EBIKE_ELEVATOR),
        0x3029 => Some(&SCENE_GARBAGE_EXPOSURE),
        0x302A => Some(&SCENE_GARBAGE_OVERFLOW),
        0x302B => Some(&SCENE_MANHOLE_COVER),
        0x302C => Some(&SCENE_FENCE_CLIMBING),
        0x302D => Some(&SCENE_BARE_SOIL),
        0x302E => Some(&SCENE_HOLE_PROTECTION_BAR),
        0x302F => Some(&SCENE_INTRUSION),
        0x3030 => Some(&SCENE_HIGH_ALTITUDE_SEATBELT),
        0x3031 => Some(&SCENE_CONSTRUCTION_OCCUPY_ROAD),
        0x3032 => Some(&SCENE_EMERGENCY_LANE_OCCUPANCY),
        0x3033 => Some(&SCENE_REVERSE_DIRECTION),
        0x3034 => Some(&SCENE_NON_MOTOR_INTRUSION),
        0x3035 => Some(&SCENE_ROAD_PONDING),
        0x3036 => Some(&SCENE_TRAFFIC_CONGESTION),
        0x3037 => Some(&SCENE_ILLEGAL_LANE_CHANGE),
        0x3038 => Some(&SCENE_GENERAL_SURVEILLANCE),
        0x3039 => Some(&SCENE_OPEN_FLAME),
        0x303A => Some(&SCENE_CLIMB_DETECTION),
        0x303B => Some(&SCENE_OPEN_FLAME),
        0x303C => Some(&SCENE_STAY_LOITERING),
        0x303D => Some(&SCENE_CHANNEL_OCCUPATION),
        0x303E => Some(&SCENE_QUEUE_CROWDING),
        0x303F => Some(&SCENE_SOCIAL_RELATIONSHIP),
        0x3040 => Some(&SCENE_FIGHT_DETECTION),
        0x3041 => Some(&SCENE_FIRE_EQUIPMENT_ABNORMAL),
        0x3042 => Some(&SCENE_MOUSE_INFESTATION),
        0x3043 => Some(&SCENE_KITCHEN_CLOTHING),
        0x3044 => Some(&SCENE_PET_RECOGNITION),
        0x3045 => Some(&SCENE_FLOW_HEAT_STATISTICS),
        0x3046 => Some(&SCENE_BAR_COUNTER_HYGIENE),
        0x3048 => Some(&SCENE_REGION_STAY),
        0x3049 => Some(&SCENE_SHELF_PLACEMENT),
        0x304A => Some(&SCENE_DAMAGE_DETECTION),
        0x304B => Some(&SCENE_STORAGE_SLOT_GOODS),
        0x304C => Some(&SCENE_PACKAGE_ZONE),
        0x304D => Some(&SCENE_GOODS_MISPLACED),
        0x3050 => Some(&SCENE_GENERAL_SURVEILLANCE),
        0x3051 => Some(&SCENE_GENERAL_SURVEILLANCE),
        0x3052 => Some(&SCENE_GENERAL_SURVEILLANCE),
        0x4001 => Some(&SCENE_PLATE_RECOGNITION),
        0x4002 => Some(&SCENE_PARKING_DETECT),
        0x4003 => Some(&SCENE_TRAFFIC_CONGESTION),
        0x6001 => Some(&SCENE_CAPTURE_PEOPLE),
        0x6002 => Some(&SCENE_CROWD_GATHERING),
        0x6101 => Some(&SCENE_CAPTURE_PEOPLE),
        0x6102 => Some(&SCENE_FACE_PERSON),
        0x6103 => Some(&SCENE_PLATE_RECOGNITION),
        0x6104 => Some(&SCENE_NON_MOTOR_INTRUSION),
        0x6105 => Some(&SCENE_SOCIAL_RELATIONSHIP),
        _ => None,
    }
}

/// Look up the real-photo scene bundle for a Uniview LiteAPI 6.4 event key.
///
/// Returns `None` for image-less events (`alarm`, `heatmap`, `people_count_area`, `people_count_line`).
pub(crate) fn for_uniview_event(key: &str) -> Option<&'static SceneBundle> {
    match key {
        "hat_detection" => Some(&SCENE_HELMET_MISSING),
        "work_clothes" => Some(&SCENE_WORK_CLOTHES),
        "sleeping" => Some(&SCENE_SLEEP_ON_DUTY),
        "off_duty" => Some(&SCENE_LEAVE_POST),
        "climbing" => Some(&SCENE_CLIMB_DETECTION),
        "fight" => Some(&SCENE_FIGHT_DETECTION),
        "fallover" => Some(&SCENE_PERSON_FALL),
        "loitering" => Some(&SCENE_STAY_LOITERING),
        "fast_moving" => Some(&SCENE_RUNNING),
        "telephoning" => Some(&SCENE_TELEPHONING),
        "smoking" => Some(&SCENE_SMOKING),
        "reflective_clothes" => Some(&SCENE_NO_REFLECTIVE_VEST),
        "falling_objects" => Some(&SCENE_FALLING_OBJECTS),
        "cross_line" => Some(&SCENE_LINE_CROSSING),
        "intrusion" => Some(&SCENE_INTRUSION),
        "people_gathering" => Some(&SCENE_CROWD_GATHERING),
        "object_left_behind" => Some(&SCENE_UNATTENDED_OBJECT),
        "structure" => Some(&SCENE_STRUCTURE_STREET),
        "person_info" => Some(&SCENE_FACE_PERSON),
        "conflagration" => Some(&SCENE_SMOKE_FIRE),
        "temperature" => Some(&SCENE_TEMPERATURE),
        _ => None,
    }
}

/// Parse JPEG width and height from SOF0/SOF1/SOF2 marker bytes (used for validation and uploaded images).
pub(crate) fn jpeg_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.len() < 4 || bytes[0] != 0xFF || bytes[1] != 0xD8 {
        return None;
    }
    let mut i = 2usize;
    while i + 1 < bytes.len() {
        while i < bytes.len() && bytes[i] == 0xFF {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let marker = bytes[i];
        i += 1;
        if marker == 0xD9 || marker == 0xDA {
            break;
        }
        if matches!(marker, 0x01 | 0xD0..=0xD7) {
            continue;
        }
        if i + 2 > bytes.len() {
            break;
        }
        let seg_len = u16::from_be_bytes([bytes[i], bytes[i + 1]]) as usize;
        if seg_len < 2 || i + seg_len > bytes.len() {
            break;
        }
        if matches!(marker, 0xC0..=0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF) {
            if seg_len >= 7 {
                let h = u16::from_be_bytes([bytes[i + 3], bytes[i + 4]]) as u32;
                let w = u16::from_be_bytes([bytes[i + 5], bytes[i + 6]]) as u32;
                if w > 0 && h > 0 {
                    return Some((w, h));
                }
            }
            break;
        }
        i += seg_len;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::itc_events::{KNOWN_EVENTS, itc_sdk_event_schema};
    use crate::uniview;

    fn assert_valid_jpeg(asset: &PhotoAsset) {
        assert!(
            asset.bytes.len() > 256,
            "{} unexpectedly tiny ({} bytes)",
            asset.name,
            asset.bytes.len()
        );
        assert_eq!(
            &asset.bytes[..2],
            &[0xFF, 0xD8],
            "{} missing JPEG SOI",
            asset.name
        );
        assert_eq!(
            &asset.bytes[asset.bytes.len() - 2..],
            &[0xFF, 0xD9],
            "{} missing JPEG EOI",
            asset.name
        );
        let dims = jpeg_dimensions(asset.bytes).expect("parse JPEG dimensions");
        assert_eq!(
            dims,
            (asset.width, asset.height),
            "{} metadata dimensions mismatch actual JPEG header",
            asset.name
        );
        let (b64, len) = asset.base64_and_len();
        assert_eq!(len, asset.bytes.len());
        assert!(!b64.is_empty());
    }

    fn assert_rect_within(label: &str, rect: PixelRect, pano: &PhotoAsset) {
        assert!(rect.left < rect.right, "{label} invalid x range");
        assert!(rect.top < rect.bottom, "{label} invalid y range");
        assert!(
            rect.right <= pano.width && rect.bottom <= pano.height,
            "{label} rect {rect:?} exceeds pano {}x{}",
            pano.width,
            pano.height
        );
    }

    #[test]
    fn all_embedded_assets_are_valid_jpegs_with_exact_dimensions_and_rects() {
        assert!(!ALL_SCENES.is_empty());
        for scene in ALL_SCENES {
            assert_valid_jpeg(scene.panorama);
            assert_valid_jpeg(scene.target);
            assert_rect_within(scene.id, scene.target_box, scene.panorama);
            if let Some(cap) = scene.cap_face {
                assert_valid_jpeg(cap);
            }
            if let Some(cb) = scene.cap_face_box {
                assert_rect_within("cap_face", cb, scene.panorama);
            }
            if let Some(lib) = scene.lib_face {
                assert_valid_jpeg(lib);
                // Face compare reference must be a distinct real photo from the capture face.
                assert_ne!(
                    lib.bytes,
                    scene.cap_face_or_target().bytes,
                    "{} lib_face must differ from cap_face",
                    scene.id
                );
            }
            if let Some(plate) = scene.plate {
                assert_valid_jpeg(plate);
            }
            if let Some(pb) = scene.plate_box {
                assert_rect_within("plate", pb, scene.panorama);
            }
            if let Some(st) = scene.structure {
                assert_valid_jpeg(st.face);
                assert_valid_jpeg(st.person);
                assert_valid_jpeg(st.vehicle);
                assert_valid_jpeg(st.plate);
                assert_rect_within("structure.face", st.face_box, scene.panorama);
                assert_rect_within("structure.person", st.person_box, scene.panorama);
                assert_rect_within("structure.vehicle", st.vehicle_box, scene.panorama);
                assert_rect_within("structure.plate", st.plate_box, scene.panorama);
            }
        }
        assert!(jpeg_dimensions(onvif_snapshot_jpeg()).is_some());
    }

    #[test]
    fn itc_catalog_image_slots_match_event_image_mappings_exhaustively() {
        let mut with_image = 0usize;
        let mut without_image = 0usize;
        for def in KNOWN_EVENTS {
            let schema = itc_sdk_event_schema(def.key).expect("schema exists");
            let has_slots = schema["schema"]["image_slots"]
                .as_array()
                .is_some_and(|a| !a.is_empty());
            let mapped = for_itc_command(def.command);
            if has_slots {
                with_image += 1;
                let bundle = mapped.unwrap_or_else(|| {
                    panic!(
                        "ITC event {} (0x{:04X}) has image_slots but no scene mapping",
                        def.key, def.command
                    )
                });
                if def.payload_kind == "face_compare" {
                    assert!(bundle.cap_face.is_some() && bundle.lib_face.is_some());
                }
                if def.payload_kind == "plate" {
                    assert!(bundle.plate.is_some());
                }
            } else {
                without_image += 1;
                assert!(
                    mapped.is_none(),
                    "ITC event {} (0x{:04X}) has no image_slots but was mapped",
                    def.key,
                    def.command
                );
            }
        }
        assert_eq!(with_image, 86);
        assert_eq!(without_image, 9);
        assert!(for_itc_command(0x9999).is_none());
    }

    #[test]
    fn uniview_catalog_supports_image_matches_event_image_mappings_exhaustively() {
        let catalog = uniview::uniview_event_catalog();
        let events = catalog["events"].as_array().expect("uniview events array");
        let mut with_image = 0usize;
        let mut without_image = 0usize;
        for ev in events {
            let key = ev["key"].as_str().expect("event key");
            let supports = ev["supports_image"].as_bool().expect("supports_image bool");
            let mapped = for_uniview_event(key);
            if supports {
                with_image += 1;
                let bundle = mapped.unwrap_or_else(|| {
                    panic!("Uniview event {key} supports_image=true but has no scene mapping")
                });
                if key == "structure" {
                    assert!(bundle.structure.is_some());
                }
                if key == "person_info" {
                    assert!(bundle.cap_face.is_some());
                }
            } else {
                without_image += 1;
                assert!(
                    mapped.is_none(),
                    "Uniview event {key} supports_image=false but was mapped"
                );
            }
        }
        assert_eq!(with_image, 21);
        assert_eq!(without_image, 4);
    }
}
