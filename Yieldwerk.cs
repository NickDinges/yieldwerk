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
// Run: dotnet run   (uses Yieldwerk.csproj, .NET 8 or newer, no NuGet packages)

using System;
using System.Collections.Generic;
using System.Globalization;
using System.Linq;

namespace Yieldwerk;

// ---------------------------------------------------------------------------
// Calendar helpers: a date is an integer = number of days since 1970-01-01 (UTC)
// ---------------------------------------------------------------------------
public static class Day
{
    private static readonly int Epoch = new DateOnly(1970, 1, 1).DayNumber;

    public static long Of(int y, int m, int d) => new DateOnly(y, m, d).DayNumber - Epoch;

    private static DateTime ToDate(long day) => DateOnly.FromDayNumber((int)(day + Epoch)).ToDateTime(TimeOnly.MinValue);

    public static string Format(long day) => ToDate(day).ToString("yyyy-MM-dd", CultureInfo.InvariantCulture);

    /// <summary>1 = Monday … 7 = Sunday</summary>
    public static long Weekday(long day)
    {
        int wd = (int)ToDate(day).DayOfWeek; // Sunday = 0
        return wd == 0 ? 7 : wd;
    }

    /// <summary>ISO calendar week number (1 … 53)</summary>
    public static int IsoWeek(long day) => ISOWeek.GetWeekOfYear(ToDate(day));

    /// <summary>e.g. "2027-W06"</summary>
    public static string IsoLabel(long day) =>
        $"{ISOWeek.GetYear(ToDate(day))}-W{IsoWeek(day):00}";

    public static long MondayOf(long day) => day - (Weekday(day) - 1);
}

// ---------------------------------------------------------------------------
// Holidays
// ---------------------------------------------------------------------------
/// <param name="Ranges">inclusive (start, end) day ranges</param>
/// <param name="CapacityLoss">share of partner capacity that is gone (0 … 1)</param>
/// <param name="DemandLoss">share of customer demand that is gone (0 … 1)</param>
public sealed record Holiday(string Name, List<(long Start, long End)> Ranges, double CapacityLoss, double DemandLoss)
{
    public bool Covers(long day) => Ranges.Any(r => day >= r.Start && day <= r.End);
}

public sealed record WeekEffect(double CapacityFactor, double DemandFactor, List<string> Names);

public sealed class HolidayCalendar(List<Holiday> holidays)
{
    /// <summary>Average holiday effect over the five working days (Mon–Fri) of a week.</summary>
    public WeekEffect Week(long monday)
    {
        double cap = 0.0, dem = 0.0;
        for (int i = 0; i < 5; i++)
        {
            double c = 1.0, d = 1.0;
            foreach (var h in holidays)
            {
                if (h.Covers(monday + i))
                {
                    c *= 1.0 - h.CapacityLoss;
                    d *= 1.0 - h.DemandLoss;
                }
            }
            cap += c;
            dem += d;
        }
        var names = holidays
            .Where(h => Enumerable.Range(0, 5).Any(i => h.Covers(monday + i)))
            .Select(h => h.Name)
            .ToList();
        return new WeekEffect(cap / 5.0, dem / 5.0, names);
    }
}

// ---------------------------------------------------------------------------
// Configuration, partner signals, quote
// ---------------------------------------------------------------------------
public enum LeadTime { Express, Standard, Flexible }

public sealed class Config
{
    public double BaseCapacity { get; init; } = 1450.0;   // machine hours per week across all partners
    public int LevelWindow { get; init; } = 8;            // weeks used to measure the current demand level
    public double Z { get; init; } = 0.8416;              // plan for the 80 % quantile of demand
    public double SignalWeight { get; init; } = 0.4;      // weight of today's partner signals for this week
    public double SignalDecayWeeks { get; init; } = 4.0;  // signals fade out with exp(-weeksAhead / 4)

    /// <summary>utilization → markup in %</summary>
    public (double Util, double Markup)[] MarkupCurve { get; init; } =
    [
        (0.00, 8.0), (0.50, 12.0), (0.70, 18.0), (0.85, 25.0), (1.00, 40.0), (1.20, 60.0),
    ];

    public double MinMarkup { get; init; } = 8.0;
    public double MaxMarkup { get; init; } = 60.0;

    /// <summary>delivery option → factor on the markup</summary>
    public Dictionary<LeadTime, double> LeadTimeFactor { get; init; } = new()
    {
        [LeadTime.Express] = 1.15, [LeadTime.Standard] = 1.0, [LeadTime.Flexible] = 0.95,
    };

    /// <summary>
    /// Price level index per delivery country (EU = 100). Example values: Eurostat price
    /// level indices for household final consumption expenditure, 2024. Update yearly.
    /// </summary>
    public Dictionary<string, double> PriceLevels { get; init; } = new()
    {
        ["DE"] = 109.0, ["FR"] = 111.0, ["PL"] = 72.0, ["PT"] = 87.0,
    };

    public string ReferenceCountry { get; init; } = "DE"; // prices are "home prices" for this country
    public double PppStrength { get; init; } = 0.5;       // 0 = ignore PPP, 1 = follow price levels fully
    public double PppMinFactor { get; init; } = 0.70;     // never cut the markup by more than 30 %
    public double PppMaxFactor { get; init; } = 1.10;     // never raise the markup by more than 10 %
}

/// <param name="LeadTimeRatio">current / normal partner lead time</param>
/// <param name="DeclineRate">share of requests partners decline (0 … 1)</param>
/// <param name="ResponseTimeRatio">current / normal time until partners quote</param>
public sealed record Signals(double LeadTimeRatio, double DeclineRate, double ResponseTimeRatio)
{
    /// <summary>
    /// Scarcity index, scaled like a utilization: each signal is turned into an
    /// "implied utilization" where normal behaviour = 0.70, then they are averaged.
    /// </summary>
    public double Scarcity()
    {
        double lt = Math.Clamp(0.70 * LeadTimeRatio, 0.0, 1.2);
        double dr = Math.Clamp(0.70 + 1.5 * (DeclineRate - 0.10), 0.0, 1.2);
        double rt = Math.Clamp(0.70 * ResponseTimeRatio, 0.0, 1.2);
        return 0.5 * lt + 0.3 * dr + 0.2 * rt;
    }
}

public sealed record Observation(long Monday, double Hours);

public sealed record Quote(double Utilization, double Markup, double Price);

// ---------------------------------------------------------------------------
// The pricer
// ---------------------------------------------------------------------------
public sealed class CapacityPricer
{
    private readonly Config _cfg;
    private readonly HolidayCalendar _calendar;
    private readonly Signals _signals;
    private readonly long _today;
    private readonly double[] _weekIndex = new double[53]; // seasonal index per ISO week 1 … 52
    private readonly double _level;
    private readonly double _sigmaRel;

    private static int Wk(int isoWeek) => Math.Min(isoWeek, 52); // treat week 53 like week 52

    /// <param name="history">past weeks, oldest first, not empty</param>
    public CapacityPricer(Config cfg, HolidayCalendar calendar, Signals signals, long today, IReadOnlyList<Observation> history)
    {
        _cfg = cfg;
        _calendar = calendar;
        _signals = signals;
        _today = today;
        int n = history.Count;

        // 1. Remove the known holiday effect, so shifting holidays do not confuse the model.
        var adjusted = history.Select(h => h.Hours / calendar.Week(h.Monday).DemandFactor).ToArray();
        double mean = adjusted.Sum() / n;

        // 2. Seasonal index: how much busier is ISO week w than an average week?
        var sum = new double[53];
        var cnt = new int[53];
        for (int i = 0; i < n; i++)
        {
            int w = Wk(Day.IsoWeek(history[i].Monday));
            sum[w] += adjusted[i];
            cnt[w]++;
        }
        for (int w = 1; w <= 52; w++)
            _weekIndex[w] = cnt[w] > 0 ? (sum[w] / cnt[w]) / mean : 1.0;

        // 3. Current level = average of the last N deseasonalized weeks.
        var deseason = new double[n];
        for (int i = 0; i < n; i++)
            deseason[i] = adjusted[i] / _weekIndex[Wk(Day.IsoWeek(history[i].Monday))];
        int k = Math.Min(cfg.LevelWindow, n);
        _level = deseason.Skip(n - k).Sum() / k;

        // 4. Relative spread (coefficient of variation) for the safety margin.
        double m = deseason.Sum() / n;
        double variance = 0.0;
        foreach (var d in deseason) variance += (d - m) * (d - m);
        _sigmaRel = Math.Sqrt(variance / Math.Max(1, n - 1)) / m;
    }

    public WeekEffect Holidays(long monday) => _calendar.Week(monday);

    /// <summary>Expected demand in machine hours.</summary>
    public double Forecast(long monday) =>
        _level * _weekIndex[Wk(Day.IsoWeek(monday))] * _calendar.Week(monday).DemandFactor;

    /// <summary>Demand we plan for: expected value plus safety margin.</summary>
    public double ForecastQuantile(long monday) => Forecast(monday) * (1.0 + _cfg.Z * _sigmaRel);

    public double Capacity(long monday) => _cfg.BaseCapacity * _calendar.Week(monday).CapacityFactor;

    public long WeeksAhead(long monday) => Math.Max(0, (monday - Day.MondayOf(_today)) / 7);

    public double Utilization(long monday)
    {
        double u = ForecastQuantile(monday) / Capacity(monday);
        double ws = _cfg.SignalWeight * Math.Exp(-WeeksAhead(monday) / _cfg.SignalDecayWeeks);
        return (1.0 - ws) * u + ws * _signals.Scarcity();
    }

    /// <summary>Piecewise linear interpolation on the markup curve.</summary>
    public double Markup(double util)
    {
        var c = _cfg.MarkupCurve;
        int last = c.Length - 1;
        double m;
        if (util <= c[0].Util) m = c[0].Markup;
        else if (util >= c[last].Util) m = c[last].Markup;
        else
        {
            m = c[0].Markup;
            for (int i = 1; i <= last; i++)
            {
                if (util <= c[i].Util)
                {
                    var (x0, y0) = c[i - 1];
                    var (x1, y1) = c[i];
                    m = y0 + (util - x0) / (x1 - x0) * (y1 - y0);
                    break;
                }
            }
        }
        return Math.Clamp(m, _cfg.MinMarkup, _cfg.MaxMarkup);
    }

    /// <summary>
    /// Purchasing power parity factor for the delivery country.
    /// Empty or unknown country → 1.0 (no adjustment), e.g. for framework contracts or tenders.
    /// </summary>
    public double PppFactor(string country)
    {
        if (country.Length == 0
            || !_cfg.PriceLevels.TryGetValue(country, out double level)
            || !_cfg.PriceLevels.TryGetValue(_cfg.ReferenceCountry, out double reference))
            return 1.0;
        double f = 1.0 - _cfg.PppStrength * (1.0 - level / reference);
        return Math.Clamp(f, _cfg.PppMinFactor, _cfg.PppMaxFactor);
    }

    /// <param name="country">ISO code of the delivery country, "" = no PPP adjustment</param>
    public Quote Quote(double cost, long deliveryDay, LeadTime leadTime = LeadTime.Standard, string country = "")
    {
        double util = Utilization(Day.MondayOf(deliveryDay));
        double factor = _cfg.LeadTimeFactor.GetValueOrDefault(leadTime, 1.0) * PppFactor(country);
        double markup = Math.Clamp(Markup(util) * factor, _cfg.MinMarkup, _cfg.MaxMarkup);
        return new Quote(util, markup, cost * (1.0 + markup / 100.0));
    }
}

// ---------------------------------------------------------------------------
// Example scenario (identical in PHP, Rust, Go and C#)
// ---------------------------------------------------------------------------
public static class Program
{
    private static HolidayCalendar BuildCalendar()
    {
        var summer = new List<(long, long)>();
        var christmas = new List<(long, long)>();
        for (int y = 2024; y <= 2028; y++)
        {
            summer.Add((Day.Of(y, 8, 1), Day.Of(y, 8, 31)));
            christmas.Add((Day.Of(y, 12, 22), Day.Of(y + 1, 1, 7)));
        }
        // Chinese New Year: factories close roughly one week before to ten days after.
        var cny = new List<(long, long)>
        {
            (Day.Of(2025, 1, 20), Day.Of(2025, 2, 9)),   // New Year 2025-01-29
            (Day.Of(2026, 2, 9), Day.Of(2026, 3, 1)),    // New Year 2026-02-17
            (Day.Of(2027, 1, 29), Day.Of(2027, 2, 17)),  // New Year 2027-02-06
        };
        return new HolidayCalendar(
        [
            new Holiday("Summer shutdown", summer, 0.40, 0.50),
            new Holiday("Christmas", christmas, 0.75, 0.70),
            new Holiday("Chinese New Year", cny, 0.15, 0.00),
        ]);
    }

    /// <summary>Synthetic order history in machine hours (in real life: from the ERP).</summary>
    private static List<Observation> BuildHistory(HolidayCalendar cal)
    {
        var history = new List<Observation>();
        int i = 0;
        for (long monday = Day.Of(2024, 12, 30); monday <= Day.Of(2026, 11, 30); monday += 7, i++)
        {
            int w = Day.IsoWeek(monday);
            double noise = (monday * 37) % 101 - 50;
            double baseHours = 900.0 + 2.0 * i + 150.0 * Math.Sin(2.0 * Math.PI * w / 52.0) + noise;
            history.Add(new Observation(monday, baseHours * cal.Week(monday).DemandFactor));
        }
        return history;
    }

    public static void Main()
    {
        CultureInfo.DefaultThreadCurrentCulture = CultureInfo.InvariantCulture;
        CultureInfo.CurrentCulture = CultureInfo.InvariantCulture;

        var calendar = BuildCalendar();
        long today = Day.Of(2026, 12, 7);
        var signals = new Signals(1.35, 0.20, 1.20); // pre-Christmas rush
        var pricer = new CapacityPricer(new Config(), calendar, signals, today, BuildHistory(calendar));

        Console.Write($"Yieldwerk plan, today {Day.Format(today)}, scarcity index {signals.Scarcity():F3}\n\n");
        Console.Write($"{"Week",-8}  {"Monday",-10}  {"Holiday",-16}  {"Capacity",8}  {"Forecast",8}  {"Util",5}  {"Markup",6}\n");
        long monday = Day.MondayOf(today);
        for (int k = 0; k < 56; k++, monday += 7)
        {
            var e = pricer.Holidays(monday);
            double util = pricer.Utilization(monday);
            double markup = pricer.Markup(util);
            Console.Write(
                $"{Day.IsoLabel(monday),-8}  {Day.Format(monday),-10}  {string.Join(", ", e.Names),-16}  " +
                $"{pricer.Capacity(monday),8:F0}  {pricer.Forecast(monday),8:F0}  {util,5:F2}  {markup,5:F1}%  " +
                $"{new string('#', (int)Math.Floor(markup / 2.0))}\n");
        }

        Console.Write("\nExample quotes for a part with production cost 2400.00 EUR\n\n");
        Console.Write($"{"Delivery",-10}  {"Holiday",-16}  {"express",10}  {"standard",10}  {"flexible",10}\n");
        foreach (var d in new[] { Day.Of(2026, 12, 23), Day.Of(2027, 2, 10), Day.Of(2027, 3, 17), Day.Of(2027, 8, 11) })
        {
            var names = string.Join(", ", pricer.Holidays(Day.MondayOf(d)).Names);
            Console.Write($"{Day.Format(d),-10}  {names,-16}");
            foreach (var lt in new[] { LeadTime.Express, LeadTime.Standard, LeadTime.Flexible })
                Console.Write($"  {pricer.Quote(2400.0, d, lt).Price,10:F2}");
            Console.Write("\n");
        }

        Console.Write("\nPurchasing power parity: same part, delivered 2027-03-17, standard delivery\n\n");
        Console.Write($"{"Country",-7}  {"Price level",11}  {"PPP factor",10}  {"Markup",6}  {"Price",10}\n");
        var cfg = new Config();
        foreach (var c in new[] { "DE", "FR", "PL", "PT", "" })
        {
            var q = pricer.Quote(2400.0, Day.Of(2027, 3, 17), LeadTime.Standard, c);
            string level = c.Length == 0 ? "-" : cfg.PriceLevels[c].ToString("F0");
            string label = c.Length == 0 ? "(off)" : c;
            Console.Write($"{label,-7}  {level,11}  {pricer.PppFactor(c),10:F3}  {q.Markup,5:F1}%  {q.Price,10:F2}\n");
        }
    }
}
