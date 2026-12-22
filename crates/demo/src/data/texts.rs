//! Longer pieces of invented text.

/// Uses every tag seen in real descriptions, plus a few the application must keep without
/// understanding them. All links go to reserved example domains.
pub(super) const RICH_DESCRIPTION: &str = r##"<h2>Goal</h2><p>Map the estuary from the <b>old ferry berth</b> to the <strong>outer buoy</strong> before the nesting season, at a depth accuracy of <i>better than 10 cm</i> &amp; an overlap of <em>at least 30&nbsp;%</em>.</p><p><s>Two boats.</s> One boat; see <a href="https://example.com/decisions/17" rel="nofollow">the decision</a>.</p><h2>Before each survey day</h2><ul><li><label><input type="checkbox" checked="checked" />Tide window checked</label></li><li><label><input type="checkbox" checked="checked" />Batteries above 90&nbsp;%</label></li><li><label><input type="checkbox" />Harbour office informed</label><ul><li><label><input type="checkbox" />By phone, not by mail</label></li></ul></li><li><label><input type="checkbox" />Spare propeller on board</label></li></ul><h2>Survey areas</h2><table><tr><td><b>Area</b></td><td><b>Lines</b></td><td><b>Tide</b></td><td><b>Hazards</b></td></tr><tr><td>Upstream</td><td>1–12</td><td>Any</td><td>Moored boats</td></tr><tr><td>River mouth</td><td>13–20</td><td>High water ± 2 h</td><td>Sand bar, <span style="background-color:#FFCC80">strong cross-current</span></td></tr><tr><td>Ferry berth</td><td>21–24</td><td>Slack water</td><td></td></tr></table><h3>Order of work</h3><ol><li>Patch test<ol><li>Roll</li><li>Pitch</li><li>Yaw</li></ol></li><li>Upstream lines</li><li>River mouth, weather permitting<br />Skip it above 4 Bft.</li></ol><h3>Overview</h3><p><img src="https://example.com/attachments/overview.png" alt="Survey areas" /></p><p>Sound speed: <code>1449.2 + 4.6 * t</code></p><blockquote>Leave the site as you found it.</blockquote><hr /><details><summary>Contacts</summary>Harbour office, channel 12</details><p dir="rtl">ملاحظة: المدخل الشمالي مغلق حتى إشعار آخر.</p>"##;

pub(super) const LONG_TITLE: &str = "Order replacement gaskets, hose clamps, two metres of marine-grade cable, the correct crimp tool this time, and a spare bilge pump, then check with the workshop whether the delivery address is still the old building or already the new one, because the last three parcels went to the wrong place and one of them was returned to the supplier, who now wants a written explanation before they ship anything on account again";

/// About two pages, for scrolling.
pub(super) fn long_description() -> String {
    const PARTS: [&str; 6] = [
        "The filter runs on every ping before gridding. It compares a depth with its neighbours and drops it when the difference cannot be explained by the slope of the bottom.",
        "Fish, bubbles and the wake of other boats all look the same to it, which is fine: none of them belongs in a chart.",
        "Steep quay walls are the hard case. A fixed threshold removes the lower edge of the wall, and with it the one feature the harbour office cares about.",
        "The current idea is to fit a plane to each patch and to measure the distance from that plane. It costs about twice as much time and still finishes before the boat has turned.",
        "Drift matters as well. When the boat is pushed sideways the beams no longer overlap as planned, so the neighbour count has to come from positions and not from ping numbers.",
        "Anything the filter drops is kept in a separate layer. Nothing is deleted, and a reviewer can bring back a whole line with one click.",
    ];
    let section = |n: usize| {
        let body: String = PARTS.iter().map(|part| format!("<p>{part}</p>")).collect();
        format!("<h3>Pass {n}</h3>{body}")
    };
    (1..=4).map(section).collect()
}
