use super::*;
use geometry::geodesic_point_from_math_angle;

const FALLON: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<message:AIXMBasicMessage xmlns:message="http://www.aixm.aero/schema/5.1/message"
    xmlns:aixm="http://www.aixm.aero/schema/5.1"
    xmlns:gml="http://www.opengis.net/gml/3.2"
    xmlns:sua="urn:us:gov:dot:faa:aim:saa:sua"
    xmlns:xlink="http://www.w3.org/1999/xlink">
  <message:hasMember>
    <aixm:Airspace gml:id="Airspace1">
      <aixm:timeSlice>
        <aixm:AirspaceTimeSlice>
          <aixm:type>OTHER</aixm:type>
          <aixm:designator>FALLON2</aixm:designator>
          <aixm:name>FALLON SOUTH 2 MOA, NV</aixm:name>
          <aixm:geometryComponent>
            <aixm:AirspaceGeometryComponent>
              <aixm:operation>BASE</aixm:operation>
              <aixm:operationSequence>1</aixm:operationSequence>
              <aixm:theAirspaceVolume>
                <aixm:AirspaceVolume>
                  <aixm:upperLimit uom="FL">180</aixm:upperLimit>
                  <aixm:upperLimitReference>STD</aixm:upperLimitReference>
                  <aixm:lowerLimit uom="FT">500</aixm:lowerLimit>
                  <aixm:lowerLimitReference>SFC</aixm:lowerLimitReference>
                  <aixm:horizontalProjection>
                    <aixm:Surface>
                      <gml:patches>
                        <gml:PolygonPatch>
                          <gml:exterior>
                            <gml:Ring>
                              <gml:curveMember>
                                <gml:Curve>
                                  <gml:segments>
                                    <gml:LineStringSegment>
                                      <gml:posList>-118.5 38.5 -117.5 38.5 -117.5 39.5 -118.5 39.5 -118.5 38.5</gml:posList>
                                    </gml:LineStringSegment>
                                  </gml:segments>
                                </gml:Curve>
                              </gml:curveMember>
                            </gml:Ring>
                          </gml:exterior>
                        </gml:PolygonPatch>
                      </gml:patches>
                    </aixm:Surface>
                  </aixm:horizontalProjection>
                </aixm:AirspaceVolume>
              </aixm:theAirspaceVolume>
            </aixm:AirspaceGeometryComponent>
          </aixm:geometryComponent>
          <aixm:geometryComponent>
            <aixm:AirspaceGeometryComponent>
              <aixm:operation>SUBTR</aixm:operation>
              <aixm:operationSequence>2</aixm:operationSequence>
              <aixm:theAirspaceVolume>
                <aixm:AirspaceVolume>
                  <aixm:upperLimit uom="FT">2000</aixm:upperLimit>
                  <aixm:upperLimitReference>SFC</aixm:upperLimitReference>
                  <aixm:lowerLimit uom="FT">GND</aixm:lowerLimit>
                  <aixm:lowerLimitReference>SFC</aixm:lowerLimitReference>
                  <aixm:horizontalProjection>
                    <aixm:Surface>
                      <gml:patches>
                        <gml:PolygonPatch>
                          <gml:exterior>
                            <gml:Ring>
                              <gml:curveMember>
                                <gml:Curve>
                                  <gml:segments>
                                    <gml:CircleByCenterPoint numArc="1">
                                      <gml:pos>-118.0 39.0</gml:pos>
                                      <gml:radius uom="NM">3</gml:radius>
                                    </gml:CircleByCenterPoint>
                                  </gml:segments>
                                </gml:Curve>
                              </gml:curveMember>
                            </gml:Ring>
                          </gml:exterior>
                        </gml:PolygonPatch>
                      </gml:patches>
                    </aixm:Surface>
                  </aixm:horizontalProjection>
                </aixm:AirspaceVolume>
              </aixm:theAirspaceVolume>
            </aixm:AirspaceGeometryComponent>
          </aixm:geometryComponent>
          <aixm:extension>
            <sua:AirspaceExtension>
              <sua:suaType>MOA</sua:suaType>
            </sua:AirspaceExtension>
          </aixm:extension>
        </aixm:AirspaceTimeSlice>
      </aixm:timeSlice>
    </aixm:Airspace>
  </message:hasMember>
</message:AIXMBasicMessage>"#;

#[test]
fn sua_3d_subtr_preserves_overhead_shelf_above_partial_altitude_cutout() {
    let volumes = parse_sua_xml("FALLON.xml", FALLON, None).unwrap();
    assert_eq!(volumes.len(), 2);
    assert!(
        volumes
            .iter()
            .any(|v| v.lower.value_ft == 500 && v.upper.value_ft == 18_000)
    );
    assert!(
        volumes
            .iter()
            .any(|v| v.lower.value_ft == 2_000 && v.upper.value_ft == 18_000)
    );
}

#[test]
fn arc_by_center_point_follows_crs84_math_angles() {
    // 0° = East (+lon, same lat), 90° = North (same lon, +lat)
    let east = geodesic_point_from_math_angle(-122.0, 47.0, 10_000.0, 0.0);
    let north = geodesic_point_from_math_angle(-122.0, 47.0, 10_000.0, 90.0);
    assert!(east[0] > -122.0 && (east[1] - 47.0).abs() < 1e-3);
    assert!((north[0] - (-122.0)).abs() < 1e-6 && north[1] > 47.0);
}

fn component(op: &str, seq: i32, limits: &str, ring: &str) -> String {
    format!(
        r#"<AirspaceGeometryComponent>
      <operation>{op}</operation><operationSequence>{seq}</operationSequence>
      <theAirspaceVolume><AirspaceVolume>{limits}
       <PolygonPatch><exterior><LinearRing><posList>{ring}</posList></LinearRing></exterior></PolygonPatch>
      </AirspaceVolume></theAirspaceVolume>
    </AirspaceGeometryComponent>"#
    )
}

fn airspace(components: &str, description: &str) -> String {
    format!(
        r#"<Airspace><AirspaceTimeSlice>
        <designator>RTEST</designator><name>R-TEST</name>{components}
        <Note><propertyName>legalDefinitionType</propertyName><translatedNote>
        <LinguisticNote><note>{description}</note></LinguisticNote>
        </translatedNote></Note><suaType>RA</suaType>
        </AirspaceTimeSlice></Airspace>"#
    )
}

const OUTER: &str = "-82 27 -80 27 -80 29 -82 29 -82 27";
const INNER: &str = "-81.5 27.5 -80.5 27.5 -80.5 28.5 -81.5 28.5 -81.5 27.5";
const UNL: &str =
    r#"<lowerLimit uom="FT">GND</lowerLimit><upperLimit uom="OTHER">UNL</upperLimit>"#;

#[test]
fn unlimited_volume_keeps_every_finite_overhead_remainder_and_inverts_ownership() {
    for (ft, annotation, excluded) in [(1200, "EXCLUSIVE", false), (70000, "INCLUSIVE", true)] {
        let cut = format!(
            r#"<lowerLimit uom="FT">GND</lowerLimit>
        <upperLimit uom="FT">{ft}</upperLimit><upperLimitReference>MSL</upperLimitReference>
        <Note><propertyName>upperLimit</propertyName><translatedNote>
        <LinguisticNote><note>{annotation}</note></LinguisticNote></translatedNote></Note>"#
        );
        let parts = component("SUBTR", 2, &cut, INNER) + &component("BASE", 1, UNL, OUTER);
        let xml = airspace(
            &parts,
            "Excluding that airspace below 1,200 feet AGL within this area.",
        );
        let result = parse_sua_xml("unlimited.xml", &xml, None).unwrap();
        assert_eq!(result.len(), 2);
        assert!(
            result
                .iter()
                .all(|s| s.upper.datum == AltitudeDatum::Unlimited)
        );
        let shelf = result.iter().find(|s| s.lower.value_ft == ft).unwrap();
        assert_eq!(shelf.lower.datum, AltitudeDatum::Msl);
        assert_eq!(shelf.lower.exclusive, excluded);
        assert_eq!(
            shelf.lower.narrative_datum,
            (ft == 1200).then_some(AltitudeDatum::Agl)
        );
    }
}

#[test]
fn cut_out_of_the_middle_keeps_both_boundaries_and_the_open_side() {
    let cut = r#"<lowerLimit uom="FL">230</lowerLimit><upperLimit uom="FL">350</upperLimit>
        <Note><propertyName>lowerLimit</propertyName><note>INCLUSIVE</note></Note>
        <Note><propertyName>upperLimit</propertyName><note>EXCLUSIVE</note></Note>"#;
    let parts = component("BASE", 1, UNL, OUTER) + &component("SUBTR", 2, cut, OUTER);
    let xml = airspace(&parts, "");
    let result = parse_sua_xml("split.xml", &xml, None).unwrap();
    assert_eq!(result.len(), 2);
    assert!(
        result
            .iter()
            .any(|s| s.upper == VerticalLimit::flight_level(230).with_exclusive(true))
    );
    assert!(
        result
            .iter()
            .any(|s| s.lower == VerticalLimit::flight_level(350)
                && s.upper.datum == AltitudeDatum::Unlimited)
    );
}

#[test]
fn an_explicit_inner_exclusion_takes_effect_only_on_its_footprint() {
    use crate::boolean2d::polygons_area_deg2;
    let limits = r#"<lowerLimit uom="FT">500</lowerLimit><lowerLimitReference>SFC</lowerLimitReference>
       <upperLimit uom="FT">10000</upperLimit><upperLimitReference>MSL</upperLimitReference>"#;
    let parts = component("BASE", 1, limits, OUTER)
        + &component("UNION", 2, &limits.replace(">500<", ">03000<"), INNER);
    for (note, area) in [
        (
            "excluding the airspace below 3000 feet AGL within the area",
            3.,
        ),
        ("", 4.),
    ] {
        let result = parse_sua_xml("local.xml", &airspace(&parts, note), None).unwrap();
        assert_eq!(result.len(), 2);
        let outer = result.iter().find(|s| s.lower.value_ft == 500).unwrap();
        assert!((polygons_area_deg2(&outer.polygons) - area).abs() < 1e-6);
    }
}

#[test]
fn compound_limits_keep_clearance_separate_from_msl_and_reject_unknown_values() {
    let limits = r#"<lowerLimit uom="FT">11000</lowerLimit><lowerLimitReference>MSL</lowerLimitReference>
       <minimumLimit uom="FT">3000</minimumLimit><minimumLimitReference>SFC</minimumLimitReference>
       <upperLimit uom="FL">180</upperLimit><upperLimitReference>STD</upperLimitReference>
       <Note><propertyName>minimumLimit</propertyName><note>INCLUSIVE</note></Note>
       <Note><propertyName>upperLimit</propertyName><note>EXCLUSIVE</note></Note>"#;
    let input = airspace(&component("BASE", 1, limits, OUTER), "");
    let result = parse_sua_xml("compound.xml", &input, None).unwrap();
    assert_eq!(result.len(), 1);
    assert_eq!(result[0].lower.value_ft, 11000);
    assert_eq!(result[0].lower.minimum_agl_ft, Some(3000));
    assert!(!result[0].lower.exclusive);
    assert_eq!(
        result[0].upper,
        VerticalLimit::flight_level(180).with_exclusive(true)
    );
    for bad in ["", "BAD", "NaN", "9999999"] {
        let malformed = input.replace(">180<", &format!(">{bad}<"));
        assert!(parse_sua_xml("bad.xml", &malformed, None).is_err());
    }
}

#[test]
fn a_terrain_dependent_roof_keeps_both_published_limits() {
    let limits = r#"<lowerLimit uom="FT">500</lowerLimit><lowerLimitReference>SFC</lowerLimitReference>
       <upperLimit uom="FT">11000</upperLimit><upperLimitReference>MSL</upperLimitReference>
       <maximumLimit uom="FT">3000</maximumLimit><maximumLimitReference>SFC</maximumLimitReference>
       <Note><propertyName>upperLimit</propertyName><note>EXCLUSIVE</note></Note>
       <Note><propertyName>maximumLimit</propertyName><note>EXCLUSIVE</note></Note>"#;
    let input = airspace(&component("BASE", 1, limits, OUTER), "");
    let result = parse_sua_xml("roof.xml", &input, None).unwrap();
    assert_eq!(result.len(), 1);
    assert_eq!(result[0].lower, VerticalLimit::agl_ft(500));
    assert_eq!(result[0].upper.datum, AltitudeDatum::Msl);
    assert_eq!(result[0].upper.value_ft, 11000);
    assert_eq!(result[0].upper.minimum_agl_ft, Some(3000));
    assert!(result[0].upper.exclusive);
}

#[test]
fn occasional_notam_floor_does_not_replace_the_agl_floor() {
    let limits = r#"<lowerLimit uom="FT">1000</lowerLimit><lowerLimitReference>SFC</lowerLimitReference>
       <minimumLimit uom="FT">200</minimumLimit><minimumLimitReference>SFC</minimumLimitReference>
       <upperLimit uom="FL">180</upperLimit><upperLimitReference>STD</upperLimitReference>"#;
    let input = airspace(
        &component("BASE", 1, limits, OUTER),
        "Occasional use to 200 feet AGL by NOTAM.",
    );
    let result = parse_sua_xml("alternate.xml", &input, None).unwrap();
    assert_eq!(result[0].lower.value_ft, 1000);
    assert_eq!(result[0].lower.datum, AltitudeDatum::Agl);
    assert_eq!(result[0].lower.minimum_agl_ft, Some(200));
}
