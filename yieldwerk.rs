//! Yieldwerk – capacity-based dynamic pricing (yield management for manufacturing)
//! Copyright (c) 2026 Nick Dinges. MIT License, see LICENSE.
//!
//! Idea: when our manufacturing partners are busy, capacity is scarce and we charge
//! a higher markup. When they are idle, we lower the markup to win more orders.
//!
//! Steps:
//!  1. Holiday calendar: every holiday reduces partner capacity and/or customer demand.
//!  2. Forecast: learn the normal seasonal pattern from past weeks, then predict demand.
//!  3. Utilization: forecast demand divided by available capacity.
//!  4. Partner signals: today's lead times, decline rate and quote response times tell us
//!     how busy partners are right now (only trusted for the next few weeks).
//!  5. Markup curve: translate utilization into a markup percentage.
//!  6. Purchasing power parity: scale the markup by the price level of the delivery country.
//!
//! Build and run: rustc -O --edition 2021 yieldwerk.rs && ./yieldwerk
//! No external crates needed.

use std::f64::consts::PI;

// ---------------------------------------------------------------------------
// Calendar helpers: a date is an integer = number of days since 1970-01-01 (UTC)
// Algorithms by Howard Hinnant ("chrono-compatible low-level date algorithms").
// ---------------------------------------------------------------------------
mod day {
    pub fn of(y: i64, m: i64, d: i64) -> i64 {
        let y = if m <= 2 { y - 1 } else { y };
        let era = (if y >= 0 { y } else { y - 399 }) / 400;
        let yoe = y - era * 400;
        let mp = (m + 9) % 12;
        let doy = (153 * mp + 2) / 5 + d - 1;
        let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
        era * 146097 + doe - 719468
    }

    pub fn civil(z: i64) -> (i64, i64, i64) {
        let z = z + 719468;
        let era = (if z >= 0 { z } else { z - 146096 }) / 146097;
        let doe = z - era * 146097;
        let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
        let y = yoe + era * 400;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let d = doy - (153 * mp + 2) / 5 + 1;
        let m = if mp < 10 { mp + 3 } else { mp - 9 };
        (if m <= 2 { y + 1 } else { y }, m, d)
    }

    pub fn format(z: i64) -> String {
        let (y, m, d) = civil(z);
        format!("{:04}-{:02}-{:02}", y, m, d)
    }

    /// 1 = Monday … 7 = Sunday (1970-01-01 was a Thursday)
    pub fn weekday(z: i64) -> i64 {
        (z.rem_euclid(7) + 3) % 7 + 1
    }

    /// ISO week: (ISO year, week number 1 … 53). The week belongs to the year of its Thursday.
    pub fn iso(z: i64) -> (i64, i64) {
        let thursday = z - (weekday(z) - 1) + 3;
        let (y, _, _) = civil(thursday);
        (y, (thursday - of(y, 1, 1)) / 7 + 1)
    }

    pub fn iso_week(z: i64) -> i64 {
        iso(z).1
    }

    /// e.g. "2027-W06"
    pub fn iso_label(z: i64) -> String {
        let (y, w) = iso(z);
        format!("{}-W{:02}", y, w)
    }

    pub fn monday_of(z: i64) -> i64 {
        z - (weekday(z) - 1)
    }
}

// ---------------------------------------------------------------------------
// Holidays
// ---------------------------------------------------------------------------
pub struct Holiday {
    pub name: &'static str,
    pub ranges: Vec<(i64, i64)>, // inclusive [start, end] day ranges
    pub capacity_loss: f64,      // share of partner capacity that is gone (0 … 1)
    pub demand_loss: f64,        // share of customer demand that is gone (0 … 1)
}

impl Holiday {
    pub fn covers(&self, day: i64) -> bool {
        self.ranges.iter().any(|&(a, b)| day >= a && day <= b)
    }
}

pub struct WeekEffect {
    pub capacity_factor: f64,
    pub demand_factor: f64,
    pub names: Vec<&'static str>,
}

pub struct HolidayCalendar {
    holidays: Vec<Holiday>,
}

impl HolidayCalendar {
    /// Average holiday effect over the five working days (Mon–Fri) of a week.
    pub fn week(&self, monday: i64) -> WeekEffect {
        let (mut cap, mut dem) = (0.0, 0.0);
        for i in 0..5 {
            let (mut c, mut d) = (1.0, 1.0);
            for h in &self.holidays {
                if h.covers(monday + i) {
                    c *= 1.0 - h.capacity_loss;
                    d *= 1.0 - h.demand_loss;
                }
            }
            cap += c;
            dem += d;
        }
        let names = self
            .holidays
            .iter()
            .filter(|h| (0..5).any(|i| h.covers(monday + i)))
            .map(|h| h.name)
            .collect();
        WeekEffect { capacity_factor: cap / 5.0, demand_factor: dem / 5.0, names }
    }
}

// ---------------------------------------------------------------------------
// Configuration, partner signals, quote
// ---------------------------------------------------------------------------
#[derive(Clone, Copy)]
pub enum LeadTime {
    Express,
    Standard,
    Flexible,
}

pub struct Config {
    pub base_capacity: f64,            // machine hours per week across all partners
    pub level_window: usize,           // weeks used to measure the current demand level
    pub z: f64,                        // plan for the 80 % quantile of demand
    pub signal_weight: f64,            // weight of today's partner signals for this week
    pub signal_decay_weeks: f64,       // signals fade out with exp(-weeks_ahead / 4)
    pub markup_curve: Vec<(f64, f64)>, // utilization → markup in %
    pub min_markup: f64,
    pub max_markup: f64,
    /// Price level index per delivery country (EU = 100). Example values: Eurostat price
    /// level indices for household final consumption expenditure, 2024. Update yearly.
    pub price_levels: Vec<(&'static str, f64)>,
    pub reference_country: &'static str, // prices are "home prices" for this country
    pub ppp_strength: f64,               // 0 = ignore PPP, 1 = follow price levels fully
    pub ppp_min_factor: f64,             // never cut the markup by more than 30 %
    pub ppp_max_factor: f64,             // never raise the markup by more than 10 %
}

impl Default for Config {
    fn default() -> Self {
        Self {
            base_capacity: 1450.0,
            level_window: 8,
            z: 0.8416,
            signal_weight: 0.4,
            signal_decay_weeks: 4.0,
            markup_curve: vec![
                (0.00, 8.0), (0.50, 12.0), (0.70, 18.0), (0.85, 25.0), (1.00, 40.0), (1.20, 60.0),
            ],
            min_markup: 8.0,
            max_markup: 60.0,
            price_levels: vec![("DE", 109.0), ("FR", 111.0), ("PL", 72.0), ("PT", 87.0)],
            reference_country: "DE",
            ppp_strength: 0.5,
            ppp_min_factor: 0.70,
            ppp_max_factor: 1.10,
        }
    }
}

impl Config {
    /// Delivery option → factor on the markup
    pub fn price_level(&self, country: &str) -> Option<f64> {
        self.price_levels.iter().find(|(c, _)| *c == country).map(|&(_, v)| v)
    }

    fn lead_time_factor(&self, lt: LeadTime) -> f64 {
        match lt {
            LeadTime::Express => 1.15,
            LeadTime::Standard => 1.0,
            LeadTime::Flexible => 0.95,
        }
    }
}

pub struct Signals {
    pub lead_time_ratio: f64,     // current / normal partner lead time
    pub decline_rate: f64,        // share of requests partners decline (0 … 1)
    pub response_time_ratio: f64, // current / normal time until partners quote
}

fn clamp(v: f64, lo: f64, hi: f64) -> f64 {
    v.max(lo).min(hi)
}

impl Signals {
    /// Scarcity index, scaled like a utilization: each signal is turned into an
    /// "implied utilization" where normal behaviour = 0.70, then they are averaged.
    pub fn scarcity(&self) -> f64 {
        let lt = clamp(0.70 * self.lead_time_ratio, 0.0, 1.2);
        let dr = clamp(0.70 + 1.5 * (self.decline_rate - 0.10), 0.0, 1.2);
        let rt = clamp(0.70 * self.response_time_ratio, 0.0, 1.2);
        0.5 * lt + 0.3 * dr + 0.2 * rt
    }
}

pub struct Observation {
    pub monday: i64,
    pub hours: f64,
}

pub struct Quote {
    pub utilization: f64,
    pub markup: f64,
    pub price: f64,
}

// ---------------------------------------------------------------------------
// The pricer
// ---------------------------------------------------------------------------
pub struct CapacityPricer {
    cfg: Config,
    calendar: HolidayCalendar,
    signals: Signals,
    today: i64,
    week_index: [f64; 53], // seasonal index per ISO week 1 … 52
    level: f64,
    sigma_rel: f64,
}

fn wk(iso_week: i64) -> usize {
    iso_week.min(52) as usize // treat week 53 like week 52
}

impl CapacityPricer {
    /// `history`: past weeks, oldest first, not empty.
    pub fn new(cfg: Config, calendar: HolidayCalendar, signals: Signals, today: i64, history: &[Observation]) -> Self {
        let n = history.len();

        // 1. Remove the known holiday effect, so shifting holidays do not confuse the model.
        let adjusted: Vec<f64> = history
            .iter()
            .map(|h| h.hours / calendar.week(h.monday).demand_factor)
            .collect();
        let mean = adjusted.iter().sum::<f64>() / n as f64;

        // 2. Seasonal index: how much busier is ISO week w than an average week?
        let mut sum = [0.0f64; 53];
        let mut cnt = [0u32; 53];
        for (i, h) in history.iter().enumerate() {
            let w = wk(day::iso_week(h.monday));
            sum[w] += adjusted[i];
            cnt[w] += 1;
        }
        let mut week_index = [1.0f64; 53];
        for w in 1..=52 {
            if cnt[w] > 0 {
                week_index[w] = (sum[w] / cnt[w] as f64) / mean;
            }
        }

        // 3. Current level = average of the last N deseasonalized weeks.
        let deseason: Vec<f64> = history
            .iter()
            .enumerate()
            .map(|(i, h)| adjusted[i] / week_index[wk(day::iso_week(h.monday))])
            .collect();
        let k = cfg.level_window.min(n);
        let level = deseason[n - k..].iter().sum::<f64>() / k as f64;

        // 4. Relative spread (coefficient of variation) for the safety margin.
        let m = deseason.iter().sum::<f64>() / n as f64;
        let var: f64 = deseason.iter().map(|d| (d - m).powi(2)).sum();
        let sigma_rel = (var / (n.max(2) - 1) as f64).sqrt() / m;

        Self { cfg, calendar, signals, today, week_index, level, sigma_rel }
    }

    pub fn holidays(&self, monday: i64) -> WeekEffect {
        self.calendar.week(monday)
    }

    /// Expected demand in machine hours.
    pub fn forecast(&self, monday: i64) -> f64 {
        let w = wk(day::iso_week(monday));
        self.level * self.week_index[w] * self.calendar.week(monday).demand_factor
    }

    /// Demand we plan for: expected value plus safety margin.
    pub fn forecast_quantile(&self, monday: i64) -> f64 {
        self.forecast(monday) * (1.0 + self.cfg.z * self.sigma_rel)
    }

    pub fn capacity(&self, monday: i64) -> f64 {
        self.cfg.base_capacity * self.calendar.week(monday).capacity_factor
    }

    pub fn weeks_ahead(&self, monday: i64) -> i64 {
        ((monday - day::monday_of(self.today)) / 7).max(0)
    }

    pub fn utilization(&self, monday: i64) -> f64 {
        let u = self.forecast_quantile(monday) / self.capacity(monday);
        let ws = self.cfg.signal_weight * (-(self.weeks_ahead(monday) as f64) / self.cfg.signal_decay_weeks).exp();
        (1.0 - ws) * u + ws * self.signals.scarcity()
    }

    /// Piecewise linear interpolation on the markup curve.
    pub fn markup(&self, util: f64) -> f64 {
        let c = &self.cfg.markup_curve;
        let (first, last) = (c[0], c[c.len() - 1]);
        let m = if util <= first.0 {
            first.1
        } else if util >= last.0 {
            last.1
        } else {
            let mut m = first.1;
            for i in 1..c.len() {
                if util <= c[i].0 {
                    let (x0, y0) = c[i - 1];
                    let (x1, y1) = c[i];
                    m = y0 + (util - x0) / (x1 - x0) * (y1 - y0);
                    break;
                }
            }
            m
        };
        clamp(m, self.cfg.min_markup, self.cfg.max_markup)
    }

    /// Purchasing power parity factor for the delivery country.
    /// Empty or unknown country → 1.0 (no adjustment), e.g. for framework contracts or tenders.
    pub fn ppp_factor(&self, country: &str) -> f64 {
        let (Some(level), Some(reference)) =
            (self.cfg.price_level(country), self.cfg.price_level(self.cfg.reference_country))
        else {
            return 1.0;
        };
        let relative = level / reference;
        let f = 1.0 - self.cfg.ppp_strength * (1.0 - relative);
        clamp(f, self.cfg.ppp_min_factor, self.cfg.ppp_max_factor)
    }

    /// `country`: ISO code of the delivery country, "" = no PPP adjustment.
    pub fn quote(&self, cost: f64, delivery_day: i64, lt: LeadTime, country: &str) -> Quote {
        let util = self.utilization(day::monday_of(delivery_day));
        let markup = clamp(
            self.markup(util) * self.cfg.lead_time_factor(lt) * self.ppp_factor(country),
            self.cfg.min_markup,
            self.cfg.max_markup,
        );
        Quote { utilization: util, markup, price: cost * (1.0 + markup / 100.0) }
    }
}

// ---------------------------------------------------------------------------
// Example scenario (identical in PHP, Rust, Go and C#)
// ---------------------------------------------------------------------------
fn build_calendar() -> HolidayCalendar {
    let mut summer = Vec::new();
    let mut christmas = Vec::new();
    for y in 2024..=2028 {
        summer.push((day::of(y, 8, 1), day::of(y, 8, 31)));
        christmas.push((day::of(y, 12, 22), day::of(y + 1, 1, 7)));
    }
    // Chinese New Year: factories close roughly one week before to ten days after.
    let cny = vec![
        (day::of(2025, 1, 20), day::of(2025, 2, 9)),  // New Year 2025-01-29
        (day::of(2026, 2, 9), day::of(2026, 3, 1)),   // New Year 2026-02-17
        (day::of(2027, 1, 29), day::of(2027, 2, 17)), // New Year 2027-02-06
    ];
    HolidayCalendar {
        holidays: vec![
            Holiday { name: "Summer shutdown", ranges: summer, capacity_loss: 0.40, demand_loss: 0.50 },
            Holiday { name: "Christmas", ranges: christmas, capacity_loss: 0.75, demand_loss: 0.70 },
            Holiday { name: "Chinese New Year", ranges: cny, capacity_loss: 0.15, demand_loss: 0.00 },
        ],
    }
}

/// Synthetic order history in machine hours (in real life: from the ERP).
fn build_history(cal: &HolidayCalendar) -> Vec<Observation> {
    let mut history = Vec::new();
    let mut monday = day::of(2024, 12, 30);
    let mut i = 0;
    while monday <= day::of(2026, 11, 30) {
        let w = day::iso_week(monday);
        let noise = ((monday * 37) % 101 - 50) as f64;
        let base = 900.0 + 2.0 * i as f64 + 150.0 * (2.0 * PI * w as f64 / 52.0).sin() + noise;
        history.push(Observation { monday, hours: base * cal.week(monday).demand_factor });
        monday += 7;
        i += 1;
    }
    history
}

fn main() {
    let calendar = build_calendar();
    let history = build_history(&calendar);
    let today = day::of(2026, 12, 7);
    let signals = Signals { lead_time_ratio: 1.35, decline_rate: 0.20, response_time_ratio: 1.20 }; // pre-Christmas rush
    let scarcity = signals.scarcity();
    let pricer = CapacityPricer::new(Config::default(), calendar, signals, today, &history);

    println!("Yieldwerk plan, today {}, scarcity index {:.3}\n", day::format(today), scarcity);
    println!("{:<8}  {:<10}  {:<16}  {:>8}  {:>8}  {:>5}  {:>6}",
        "Week", "Monday", "Holiday", "Capacity", "Forecast", "Util", "Markup");
    let mut monday = day::monday_of(today);
    for _ in 0..56 {
        let e = pricer.holidays(monday);
        let util = pricer.utilization(monday);
        let markup = pricer.markup(util);
        println!("{:<8}  {:<10}  {:<16}  {:>8.0}  {:>8.0}  {:>5.2}  {:>5.1}%  {}",
            day::iso_label(monday), day::format(monday), e.names.join(", "),
            pricer.capacity(monday), pricer.forecast(monday), util, markup,
            "#".repeat((markup / 2.0).floor() as usize));
        monday += 7;
    }

    println!("\nExample quotes for a part with production cost 2400.00 EUR\n");
    println!("{:<10}  {:<16}  {:>10}  {:>10}  {:>10}", "Delivery", "Holiday", "express", "standard", "flexible");
    for d in [day::of(2026, 12, 23), day::of(2027, 2, 10), day::of(2027, 3, 17), day::of(2027, 8, 11)] {
        let names = pricer.holidays(day::monday_of(d)).names.join(", ");
        print!("{:<10}  {:<16}", day::format(d), names);
        for lt in [LeadTime::Express, LeadTime::Standard, LeadTime::Flexible] {
            print!("  {:>10.2}", pricer.quote(2400.0, d, lt, "").price);
        }
        println!();
    }

    println!("\nPurchasing power parity: same part, delivered 2027-03-17, standard delivery\n");
    println!("{:<7}  {:>11}  {:>10}  {:>6}  {:>10}", "Country", "Price level", "PPP factor", "Markup", "Price");
    let cfg = Config::default();
    for c in ["DE", "FR", "PL", "PT", ""] {
        let q = pricer.quote(2400.0, day::of(2027, 3, 17), LeadTime::Standard, c);
        let level = cfg.price_level(c).map_or("-".to_string(), |v| format!("{:.0}", v));
        println!("{:<7}  {:>11}  {:>10.3}  {:>5.1}%  {:>10.2}",
            if c.is_empty() { "(off)" } else { c }, level, pricer.ppp_factor(c), q.markup, q.price);
    }
}
