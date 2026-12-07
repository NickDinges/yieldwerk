// Yieldwerk – capacity-based dynamic pricing (yield management for manufacturing)
// Copyright (c) 2026 Nick Dinges. MIT License, see LICENSE.
//
// Idea: when our manufacturing partners are busy, capacity is scarce and we charge
// a higher markup. When they are idle, we lower the markup to win more orders.
//
// Steps:
//  1. Holiday calendar: every holiday reduces partner capacity and/or customer demand.
//  2. Forecast: learn the normal seasonal pattern from past weeks, then predict demand.
//  3. Utilization: forecast demand divided by available capacity.
//  4. Partner signals: today's lead times, decline rate and quote response times tell us
//     how busy partners are right now (only trusted for the next few weeks).
//  5. Markup curve: translate utilization into a markup percentage.
//  6. Purchasing power parity: scale the markup by the price level of the delivery country.
//
// Run: go run yieldwerk.go
// Only the standard library is used.
package main

import (
	"fmt"
	"math"
	"strings"
	"time"
)

// ---------------------------------------------------------------------------
// Calendar helpers: a date is an integer = number of days since 1970-01-01 (UTC)
// ---------------------------------------------------------------------------

func dayOf(y, m, d int) int64 {
	return time.Date(y, time.Month(m), d, 0, 0, 0, 0, time.UTC).Unix() / 86400
}

func toTime(day int64) time.Time { return time.Unix(day*86400, 0).UTC() }

func dayFormat(day int64) string { return toTime(day).Format("2006-01-02") }

// weekday returns 1 = Monday … 7 = Sunday.
func weekday(day int64) int64 {
	wd := int64(toTime(day).Weekday()) // Sunday = 0
	if wd == 0 {
		return 7
	}
	return wd
}

func isoWeek(day int64) int {
	_, w := toTime(day).ISOWeek()
	return w
}

// isoLabel returns e.g. "2027-W06".
func isoLabel(day int64) string {
	y, w := toTime(day).ISOWeek()
	return fmt.Sprintf("%d-W%02d", y, w)
}

func mondayOf(day int64) int64 { return day - (weekday(day) - 1) }

// ---------------------------------------------------------------------------
// Holidays
// ---------------------------------------------------------------------------

type Holiday struct {
	Name         string
	Ranges       [][2]int64 // inclusive [start, end] day ranges
	CapacityLoss float64    // share of partner capacity that is gone (0 … 1)
	DemandLoss   float64    // share of customer demand that is gone (0 … 1)
}

func (h Holiday) Covers(day int64) bool {
	for _, r := range h.Ranges {
		if day >= r[0] && day <= r[1] {
			return true
		}
	}
	return false
}

type WeekEffect struct {
	CapacityFactor float64
	DemandFactor   float64
	Names          []string
}

type HolidayCalendar struct {
	Holidays []Holiday
}

// Week returns the average holiday effect over the five working days (Mon–Fri).
func (c HolidayCalendar) Week(monday int64) WeekEffect {
	capSum, demSum := 0.0, 0.0
	for i := int64(0); i < 5; i++ {
		cf, df := 1.0, 1.0
		for _, h := range c.Holidays {
			if h.Covers(monday + i) {
				cf *= 1 - h.CapacityLoss
				df *= 1 - h.DemandLoss
			}
		}
		capSum += cf
		demSum += df
	}
	var names []string
	for _, h := range c.Holidays {
		for i := int64(0); i < 5; i++ {
			if h.Covers(monday + i) {
				names = append(names, h.Name)
				break
			}
		}
	}
	return WeekEffect{capSum / 5, demSum / 5, names}
}

// ---------------------------------------------------------------------------
// Configuration, partner signals, quote
// ---------------------------------------------------------------------------

type LeadTime string

const (
	Express  LeadTime = "express"
	Standard LeadTime = "standard"
	Flexible LeadTime = "flexible"
)

type Config struct {
	BaseCapacity     float64      // machine hours per week across all partners
	LevelWindow      int          // weeks used to measure the current demand level
	Z                float64      // plan for the 80 % quantile of demand
	SignalWeight     float64      // weight of today's partner signals for this week
	SignalDecayWeeks float64      // signals fade out with exp(-weeksAhead / 4)
	MarkupCurve      [][2]float64 // utilization → markup in %
	MinMarkup        float64
	MaxMarkup        float64
	LeadTimeFactor   map[LeadTime]float64 // delivery option → factor on the markup

	// Price level index per delivery country (EU = 100). Example values: Eurostat price
	// level indices for household final consumption expenditure, 2024. Update yearly.
	PriceLevels      map[string]float64
	ReferenceCountry string  // prices are "home prices" for this country
	PPPStrength      float64 // 0 = ignore PPP, 1 = follow price levels fully
	PPPMinFactor     float64 // never cut the markup by more than 30 %
	PPPMaxFactor     float64 // never raise the markup by more than 10 %
}

func DefaultConfig() Config {
	return Config{
		BaseCapacity:     1450,
		LevelWindow:      8,
		Z:                0.8416,
		SignalWeight:     0.4,
		SignalDecayWeeks: 4,
		MarkupCurve: [][2]float64{
			{0.00, 8.0}, {0.50, 12.0}, {0.70, 18.0}, {0.85, 25.0}, {1.00, 40.0}, {1.20, 60.0},
		},
		MinMarkup:        8,
		MaxMarkup:        60,
		LeadTimeFactor:   map[LeadTime]float64{Express: 1.15, Standard: 1.0, Flexible: 0.95},
		PriceLevels:      map[string]float64{"DE": 109, "FR": 111, "PL": 72, "PT": 87},
		ReferenceCountry: "DE",
		PPPStrength:      0.5,
		PPPMinFactor:     0.70,
		PPPMaxFactor:     1.10,
	}
}

type Signals struct {
	LeadTimeRatio     float64 // current / normal partner lead time
	DeclineRate       float64 // share of requests partners decline (0 … 1)
	ResponseTimeRatio float64 // current / normal time until partners quote
}

func clamp(v, lo, hi float64) float64 { return math.Max(lo, math.Min(hi, v)) }

// Scarcity returns a scarcity index, scaled like a utilization: each signal is turned
// into an "implied utilization" where normal behaviour = 0.70, then they are averaged.
func (s Signals) Scarcity() float64 {
	lt := clamp(0.70*s.LeadTimeRatio, 0, 1.2)
	dr := clamp(0.70+1.5*(s.DeclineRate-0.10), 0, 1.2)
	rt := clamp(0.70*s.ResponseTimeRatio, 0, 1.2)
	return 0.5*lt + 0.3*dr + 0.2*rt
}

type Observation struct {
	Monday int64
	Hours  float64
}

type Quote struct {
	Utilization, Markup, Price float64
}

// ---------------------------------------------------------------------------
// The pricer
// ---------------------------------------------------------------------------

type CapacityPricer struct {
	cfg       Config
	calendar  HolidayCalendar
	signals   Signals
	today     int64
	weekIndex [53]float64 // seasonal index per ISO week 1 … 52
	level     float64
	sigmaRel  float64
}

func wk(w int) int { // treat week 53 like week 52
	if w > 52 {
		return 52
	}
	return w
}

// NewCapacityPricer fits the model. history: past weeks, oldest first, not empty.
func NewCapacityPricer(cfg Config, cal HolidayCalendar, sig Signals, today int64, history []Observation) *CapacityPricer {
	p := &CapacityPricer{cfg: cfg, calendar: cal, signals: sig, today: today}
	n := len(history)

	// 1. Remove the known holiday effect, so shifting holidays do not confuse the model.
	adjusted := make([]float64, n)
	mean := 0.0
	for i, h := range history {
		adjusted[i] = h.Hours / cal.Week(h.Monday).DemandFactor
		mean += adjusted[i]
	}
	mean /= float64(n)

	// 2. Seasonal index: how much busier is ISO week w than an average week?
	var sum [53]float64
	var cnt [53]int
	for i, h := range history {
		w := wk(isoWeek(h.Monday))
		sum[w] += adjusted[i]
		cnt[w]++
	}
	for w := 1; w <= 52; w++ {
		p.weekIndex[w] = 1.0
		if cnt[w] > 0 {
			p.weekIndex[w] = (sum[w] / float64(cnt[w])) / mean
		}
	}

	// 3. Current level = average of the last N deseasonalized weeks.
	deseason := make([]float64, n)
	for i, h := range history {
		deseason[i] = adjusted[i] / p.weekIndex[wk(isoWeek(h.Monday))]
	}
	k := cfg.LevelWindow
	if k > n {
		k = n
	}
	for _, d := range deseason[n-k:] {
		p.level += d
	}
	p.level /= float64(k)

	// 4. Relative spread (coefficient of variation) for the safety margin.
	m := 0.0
	for _, d := range deseason {
		m += d
	}
	m /= float64(n)
	v := 0.0
	for _, d := range deseason {
		v += (d - m) * (d - m)
	}
	denom := n - 1
	if denom < 1 {
		denom = 1
	}
	p.sigmaRel = math.Sqrt(v/float64(denom)) / m
	return p
}

func (p *CapacityPricer) Holidays(monday int64) WeekEffect { return p.calendar.Week(monday) }

// Forecast returns the expected demand in machine hours.
func (p *CapacityPricer) Forecast(monday int64) float64 {
	return p.level * p.weekIndex[wk(isoWeek(monday))] * p.calendar.Week(monday).DemandFactor
}

// ForecastQuantile returns the demand we plan for: expected value plus safety margin.
func (p *CapacityPricer) ForecastQuantile(monday int64) float64 {
	return p.Forecast(monday) * (1 + p.cfg.Z*p.sigmaRel)
}

func (p *CapacityPricer) Capacity(monday int64) float64 {
	return p.cfg.BaseCapacity * p.calendar.Week(monday).CapacityFactor
}

func (p *CapacityPricer) WeeksAhead(monday int64) int64 {
	w := (monday - mondayOf(p.today)) / 7
	if w < 0 {
		return 0
	}
	return w
}

func (p *CapacityPricer) Utilization(monday int64) float64 {
	u := p.ForecastQuantile(monday) / p.Capacity(monday)
	ws := p.cfg.SignalWeight * math.Exp(-float64(p.WeeksAhead(monday))/p.cfg.SignalDecayWeeks)
	return (1-ws)*u + ws*p.signals.Scarcity()
}

// Markup does a piecewise linear interpolation on the markup curve.
func (p *CapacityPricer) Markup(util float64) float64 {
	c := p.cfg.MarkupCurve
	last := len(c) - 1
	var m float64
	switch {
	case util <= c[0][0]:
		m = c[0][1]
	case util >= c[last][0]:
		m = c[last][1]
	default:
		m = c[0][1]
		for i := 1; i <= last; i++ {
			if util <= c[i][0] {
				x0, y0, x1, y1 := c[i-1][0], c[i-1][1], c[i][0], c[i][1]
				m = y0 + (util-x0)/(x1-x0)*(y1-y0)
				break
			}
		}
	}
	return clamp(m, p.cfg.MinMarkup, p.cfg.MaxMarkup)
}

// PPPFactor returns the purchasing power parity factor for the delivery country.
// Empty or unknown country → 1.0 (no adjustment), e.g. for framework contracts or tenders.
func (p *CapacityPricer) PPPFactor(country string) float64 {
	level, ok := p.cfg.PriceLevels[country]
	reference, okRef := p.cfg.PriceLevels[p.cfg.ReferenceCountry]
	if country == "" || !ok || !okRef {
		return 1.0
	}
	f := 1 - p.cfg.PPPStrength*(1-level/reference)
	return clamp(f, p.cfg.PPPMinFactor, p.cfg.PPPMaxFactor)
}

// Quote prices a part. country: ISO code of the delivery country, "" = no PPP adjustment.
func (p *CapacityPricer) Quote(cost float64, deliveryDay int64, lt LeadTime, country string) Quote {
	util := p.Utilization(mondayOf(deliveryDay))
	f, ok := p.cfg.LeadTimeFactor[lt]
	if !ok {
		f = 1.0
	}
	markup := clamp(p.Markup(util)*f*p.PPPFactor(country), p.cfg.MinMarkup, p.cfg.MaxMarkup)
	return Quote{util, markup, cost * (1 + markup/100)}
}

// ---------------------------------------------------------------------------
// Example scenario (identical in PHP, Rust, Go and C#)
// ---------------------------------------------------------------------------

func buildCalendar() HolidayCalendar {
	var summer, christmas [][2]int64
	for y := 2024; y <= 2028; y++ {
		summer = append(summer, [2]int64{dayOf(y, 8, 1), dayOf(y, 8, 31)})
		christmas = append(christmas, [2]int64{dayOf(y, 12, 22), dayOf(y+1, 1, 7)})
	}
	// Chinese New Year: factories close roughly one week before to ten days after.
	cny := [][2]int64{
		{dayOf(2025, 1, 20), dayOf(2025, 2, 9)},  // New Year 2025-01-29
		{dayOf(2026, 2, 9), dayOf(2026, 3, 1)},   // New Year 2026-02-17
		{dayOf(2027, 1, 29), dayOf(2027, 2, 17)}, // New Year 2027-02-06
	}
	return HolidayCalendar{[]Holiday{
		{"Summer shutdown", summer, 0.40, 0.50},
		{"Christmas", christmas, 0.75, 0.70},
		{"Chinese New Year", cny, 0.15, 0.00},
	}}
}

// buildHistory creates a synthetic order history in machine hours (in real life: from the ERP).
func buildHistory(cal HolidayCalendar) []Observation {
	var history []Observation
	i := 0
	for monday := dayOf(2024, 12, 30); monday <= dayOf(2026, 11, 30); monday += 7 {
		w := isoWeek(monday)
		noise := float64((monday*37)%101 - 50)
		base := 900 + 2*float64(i) + 150*math.Sin(2*math.Pi*float64(w)/52) + noise
		history = append(history, Observation{monday, base * cal.Week(monday).DemandFactor})
		i++
	}
	return history
}

func main() {
	calendar := buildCalendar()
	today := dayOf(2026, 12, 7)
	signals := Signals{LeadTimeRatio: 1.35, DeclineRate: 0.20, ResponseTimeRatio: 1.20} // pre-Christmas rush
	pricer := NewCapacityPricer(DefaultConfig(), calendar, signals, today, buildHistory(calendar))

	fmt.Printf("Yieldwerk plan, today %s, scarcity index %.3f\n\n", dayFormat(today), signals.Scarcity())
	fmt.Printf("%-8s  %-10s  %-16s  %8s  %8s  %5s  %6s\n",
		"Week", "Monday", "Holiday", "Capacity", "Forecast", "Util", "Markup")
	monday := mondayOf(today)
	for k := 0; k < 56; k++ {
		e := pricer.Holidays(monday)
		util := pricer.Utilization(monday)
		markup := pricer.Markup(util)
		fmt.Printf("%-8s  %-10s  %-16s  %8.0f  %8.0f  %5.2f  %5.1f%%  %s\n",
			isoLabel(monday), dayFormat(monday), strings.Join(e.Names, ", "),
			pricer.Capacity(monday), pricer.Forecast(monday), util, markup,
			strings.Repeat("#", int(math.Floor(markup/2))))
		monday += 7
	}

	fmt.Printf("\nExample quotes for a part with production cost 2400.00 EUR\n\n")
	fmt.Printf("%-10s  %-16s  %10s  %10s  %10s\n", "Delivery", "Holiday", "express", "standard", "flexible")
	for _, d := range []int64{dayOf(2026, 12, 23), dayOf(2027, 2, 10), dayOf(2027, 3, 17), dayOf(2027, 8, 11)} {
		names := strings.Join(pricer.Holidays(mondayOf(d)).Names, ", ")
		fmt.Printf("%-10s  %-16s", dayFormat(d), names)
		for _, lt := range []LeadTime{Express, Standard, Flexible} {
			fmt.Printf("  %10.2f", pricer.Quote(2400, d, lt, "").Price)
		}
		fmt.Println()
	}

	fmt.Printf("\nPurchasing power parity: same part, delivered 2027-03-17, standard delivery\n\n")
	fmt.Printf("%-7s  %11s  %10s  %6s  %10s\n", "Country", "Price level", "PPP factor", "Markup", "Price")
	cfg := DefaultConfig()
	for _, c := range []string{"DE", "FR", "PL", "PT", ""} {
		q := pricer.Quote(2400, dayOf(2027, 3, 17), Standard, c)
		level, label := "-", "(off)"
		if c != "" {
			level, label = fmt.Sprintf("%.0f", cfg.PriceLevels[c]), c
		}
		fmt.Printf("%-7s  %11s  %10.3f  %5.1f%%  %10.2f\n", label, level, pricer.PPPFactor(c), q.Markup, q.Price)
	}
}
