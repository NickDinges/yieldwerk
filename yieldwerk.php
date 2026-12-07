<?php
/**
 * Yieldwerk – capacity-based dynamic pricing (yield management for manufacturing)
 * Copyright (c) 2026 Nick Dinges. MIT License, see LICENSE.
 *
 * Idea: when our manufacturing partners are busy, capacity is scarce and we charge
 * a higher markup. When they are idle, we lower the markup to win more orders.
 *
 * Steps:
 *  1. Holiday calendar: every holiday reduces partner capacity and/or customer demand.
 *  2. Forecast: learn the normal seasonal pattern from past weeks, then predict demand.
 *  3. Utilization: forecast demand divided by available capacity.
 *  4. Partner signals: today's lead times, decline rate and quote response times tell us
 *     how busy partners are right now (only trusted for the next few weeks).
 *  5. Markup curve: translate utilization into a markup percentage.
 *  6. Purchasing power parity: scale the markup by the price level of the delivery country.
 *
 * Run: php yieldwerk.php
 */

declare(strict_types=1);

// ---------------------------------------------------------------------------
// Calendar helpers: a date is an integer = number of days since 1970-01-01 (UTC)
// ---------------------------------------------------------------------------
final class Day
{
    public static function of(int $y, int $m, int $d): int
    {
        return intdiv(gmmktime(0, 0, 0, $m, $d, $y), 86400);
    }

    public static function format(int $day): string
    {
        return gmdate('Y-m-d', $day * 86400);
    }

    /** 1 = Monday … 7 = Sunday */
    public static function weekday(int $day): int
    {
        return (int) gmdate('N', $day * 86400);
    }

    /** ISO calendar week number (1 … 53) */
    public static function isoWeek(int $day): int
    {
        return (int) gmdate('W', $day * 86400);
    }

    /** e.g. "2027-W06" */
    public static function isoLabel(int $day): string
    {
        return gmdate('o-\WW', $day * 86400);
    }

    public static function mondayOf(int $day): int
    {
        return $day - (self::weekday($day) - 1);
    }
}

// ---------------------------------------------------------------------------
// Holidays
// ---------------------------------------------------------------------------
final class Holiday
{
    /**
     * @param array<int, array{0:int, 1:int}> $ranges inclusive [start, end] day ranges
     * @param float $capacityLoss share of partner capacity that is gone (0 … 1)
     * @param float $demandLoss   share of customer demand that is gone (0 … 1)
     */
    public function __construct(
        public string $name,
        public array $ranges,
        public float $capacityLoss,
        public float $demandLoss,
    ) {}

    public function covers(int $day): bool
    {
        foreach ($this->ranges as [$start, $end]) {
            if ($day >= $start && $day <= $end) {
                return true;
            }
        }
        return false;
    }
}

final class WeekEffect
{
    /** @param string[] $names */
    public function __construct(
        public float $capacityFactor,
        public float $demandFactor,
        public array $names,
    ) {}
}

final class HolidayCalendar
{
    /** @param Holiday[] $holidays */
    public function __construct(private array $holidays) {}

    /** Average holiday effect over the five working days (Mon–Fri) of a week. */
    public function week(int $monday): WeekEffect
    {
        $cap = 0.0;
        $dem = 0.0;
        for ($i = 0; $i < 5; $i++) {
            $c = 1.0;
            $d = 1.0;
            foreach ($this->holidays as $h) {
                if ($h->covers($monday + $i)) {
                    $c *= 1.0 - $h->capacityLoss;
                    $d *= 1.0 - $h->demandLoss;
                }
            }
            $cap += $c;
            $dem += $d;
        }
        $names = [];
        foreach ($this->holidays as $h) {
            for ($i = 0; $i < 5; $i++) {
                if ($h->covers($monday + $i)) {
                    $names[] = $h->name;
                    break;
                }
            }
        }
        return new WeekEffect($cap / 5.0, $dem / 5.0, $names);
    }
}

// ---------------------------------------------------------------------------
// Configuration, partner signals, quote
// ---------------------------------------------------------------------------
final class Config
{
    public float $baseCapacity = 1450.0;   // machine hours per week across all partners
    public int $levelWindow = 8;           // weeks used to measure the current demand level
    public float $z = 0.8416;              // plan for the 80 % quantile of demand
    public float $signalWeight = 0.4;      // weight of today's partner signals for this week
    public float $signalDecayWeeks = 4.0;  // signals fade out with exp(-weeksAhead / 4)
    /** @var array<int, array{0: float, 1: float}> utilization → markup in % */
    public array $markupCurve = [
        [0.00, 8.0], [0.50, 12.0], [0.70, 18.0], [0.85, 25.0], [1.00, 40.0], [1.20, 60.0],
    ];
    public float $minMarkup = 8.0;
    public float $maxMarkup = 60.0;
    /** @var array<string, float> delivery option → factor on the markup */
    public array $leadTimeFactor = ['express' => 1.15, 'standard' => 1.0, 'flexible' => 0.95];

    /**
     * Price level index per delivery country (EU = 100). Example values: Eurostat price
     * level indices for household final consumption expenditure, 2024. Update yearly.
     * @var array<string, float>
     */
    public array $priceLevels = ['DE' => 109.0, 'FR' => 111.0, 'PL' => 72.0, 'PT' => 87.0];
    public string $referenceCountry = 'DE'; // prices are "home prices" for this country
    public float $pppStrength = 0.5;        // 0 = ignore PPP, 1 = follow price levels fully
    public float $pppMinFactor = 0.70;      // never cut the markup by more than 30 %
    public float $pppMaxFactor = 1.10;      // never raise the markup by more than 10 %
}

final class Signals
{
    public function __construct(
        public float $leadTimeRatio,      // current / normal partner lead time
        public float $declineRate,        // share of requests partners decline (0 … 1)
        public float $responseTimeRatio,  // current / normal time until partners quote
    ) {}

    /**
     * Scarcity index, scaled like a utilization: each signal is turned into an
     * "implied utilization" where normal behaviour = 0.70, then they are averaged.
     */
    public function scarcity(): float
    {
        $lt = clamp(0.70 * $this->leadTimeRatio, 0.0, 1.2);
        $dr = clamp(0.70 + 1.5 * ($this->declineRate - 0.10), 0.0, 1.2);
        $rt = clamp(0.70 * $this->responseTimeRatio, 0.0, 1.2);
        return 0.5 * $lt + 0.3 * $dr + 0.2 * $rt;
    }
}

final class Quote
{
    public function __construct(
        public float $utilization,
        public float $markup,
        public float $price,
    ) {}
}

function clamp(float $v, float $lo, float $hi): float
{
    return max($lo, min($hi, $v));
}

// ---------------------------------------------------------------------------
// The pricer
// ---------------------------------------------------------------------------
final class CapacityPricer
{
    /** @var array<int, float> seasonal index per ISO week 1 … 52 */
    private array $weekIndex = [];
    private float $level = 0.0;
    private float $sigmaRel = 0.0;

    /**
     * @param array<int, array{monday:int, hours:float}> $history past weeks, oldest first
     */
    public function __construct(
        private Config $cfg,
        private HolidayCalendar $calendar,
        private Signals $signals,
        private int $today,
        array $history,
    ) {
        $this->fit($history);
    }

    private static function wk(int $isoWeek): int
    {
        return min($isoWeek, 52); // treat week 53 like week 52
    }

    private function fit(array $history): void
    {
        $n = count($history);

        // 1. Remove the known holiday effect, so shifting holidays do not confuse the model.
        $adjusted = [];
        foreach ($history as $h) {
            $adjusted[] = $h['hours'] / $this->calendar->week($h['monday'])->demandFactor;
        }
        $mean = array_sum($adjusted) / $n;

        // 2. Seasonal index: how much busier is ISO week w than an average week?
        $sum = [];
        $cnt = [];
        foreach ($history as $i => $h) {
            $w = self::wk(Day::isoWeek($h['monday']));
            $sum[$w] = ($sum[$w] ?? 0.0) + $adjusted[$i];
            $cnt[$w] = ($cnt[$w] ?? 0) + 1;
        }
        for ($w = 1; $w <= 52; $w++) {
            $this->weekIndex[$w] = isset($sum[$w]) ? ($sum[$w] / $cnt[$w]) / $mean : 1.0;
        }

        // 3. Current level = average of the last N deseasonalized weeks.
        $deseason = [];
        foreach ($history as $i => $h) {
            $deseason[] = $adjusted[$i] / $this->weekIndex[self::wk(Day::isoWeek($h['monday']))];
        }
        $k = min($this->cfg->levelWindow, $n);
        $this->level = array_sum(array_slice($deseason, -$k)) / $k;

        // 4. Relative spread (coefficient of variation) for the safety margin.
        $m = array_sum($deseason) / $n;
        $var = 0.0;
        foreach ($deseason as $d) {
            $var += ($d - $m) ** 2;
        }
        $this->sigmaRel = sqrt($var / max(1, $n - 1)) / $m;
    }

    public function holidays(int $monday): WeekEffect
    {
        return $this->calendar->week($monday);
    }

    /** Expected demand in machine hours. */
    public function forecast(int $monday): float
    {
        $w = self::wk(Day::isoWeek($monday));
        return $this->level * $this->weekIndex[$w] * $this->calendar->week($monday)->demandFactor;
    }

    /** Demand we plan for: expected value plus safety margin. */
    public function forecastQuantile(int $monday): float
    {
        return $this->forecast($monday) * (1.0 + $this->cfg->z * $this->sigmaRel);
    }

    public function capacity(int $monday): float
    {
        return $this->cfg->baseCapacity * $this->calendar->week($monday)->capacityFactor;
    }

    public function weeksAhead(int $monday): int
    {
        return max(0, intdiv($monday - Day::mondayOf($this->today), 7));
    }

    public function utilization(int $monday): float
    {
        $u = $this->forecastQuantile($monday) / $this->capacity($monday);
        $ws = $this->cfg->signalWeight * exp(-$this->weeksAhead($monday) / $this->cfg->signalDecayWeeks);
        return (1.0 - $ws) * $u + $ws * $this->signals->scarcity();
    }

    /** Piecewise linear interpolation on the markup curve. */
    public function markup(float $util): float
    {
        $c = $this->cfg->markupCurve;
        $last = count($c) - 1;
        if ($util <= $c[0][0]) {
            $m = $c[0][1];
        } elseif ($util >= $c[$last][0]) {
            $m = $c[$last][1];
        } else {
            $m = $c[0][1];
            for ($i = 1; $i <= $last; $i++) {
                if ($util <= $c[$i][0]) {
                    [$x0, $y0] = $c[$i - 1];
                    [$x1, $y1] = $c[$i];
                    $m = $y0 + ($util - $x0) / ($x1 - $x0) * ($y1 - $y0);
                    break;
                }
            }
        }
        return clamp($m, $this->cfg->minMarkup, $this->cfg->maxMarkup);
    }

    /**
     * Purchasing power parity factor for the delivery country.
     * Empty or unknown country → 1.0 (no adjustment), e.g. for framework contracts or tenders.
     */
    public function pppFactor(string $country): float
    {
        $levels = $this->cfg->priceLevels;
        if ($country === '' || !isset($levels[$country])) {
            return 1.0;
        }
        $relative = $levels[$country] / $levels[$this->cfg->referenceCountry];
        $f = 1.0 - $this->cfg->pppStrength * (1.0 - $relative);
        return clamp($f, $this->cfg->pppMinFactor, $this->cfg->pppMaxFactor);
    }

    /** @param string $country ISO code of the delivery country, '' = no PPP adjustment */
    public function quote(float $cost, int $deliveryDay, string $leadTime = 'standard', string $country = ''): Quote
    {
        $monday = Day::mondayOf($deliveryDay);
        $util = $this->utilization($monday);
        $factor = ($this->cfg->leadTimeFactor[$leadTime] ?? 1.0) * $this->pppFactor($country);
        $markup = clamp($this->markup($util) * $factor, $this->cfg->minMarkup, $this->cfg->maxMarkup);
        return new Quote($util, $markup, $cost * (1.0 + $markup / 100.0));
    }
}

// ---------------------------------------------------------------------------
// Example scenario (identical in PHP, Rust, Go and C#)
// ---------------------------------------------------------------------------
function buildCalendar(): HolidayCalendar
{
    $summer = [];
    $christmas = [];
    for ($y = 2024; $y <= 2028; $y++) {
        $summer[] = [Day::of($y, 8, 1), Day::of($y, 8, 31)];
        $christmas[] = [Day::of($y, 12, 22), Day::of($y + 1, 1, 7)];
    }
    // Chinese New Year: factories close roughly one week before to ten days after.
    $cny = [
        [Day::of(2025, 1, 20), Day::of(2025, 2, 9)],   // New Year 2025-01-29
        [Day::of(2026, 2, 9), Day::of(2026, 3, 1)],    // New Year 2026-02-17
        [Day::of(2027, 1, 29), Day::of(2027, 2, 17)],  // New Year 2027-02-06
    ];
    return new HolidayCalendar([
        new Holiday('Summer shutdown', $summer, 0.40, 0.50),
        new Holiday('Christmas', $christmas, 0.75, 0.70),
        new Holiday('Chinese New Year', $cny, 0.15, 0.00),
    ]);
}

/** Synthetic order history in machine hours (in real life: from the ERP). */
function buildHistory(HolidayCalendar $cal): array
{
    $history = [];
    $i = 0;
    for ($monday = Day::of(2024, 12, 30); $monday <= Day::of(2026, 11, 30); $monday += 7) {
        $w = Day::isoWeek($monday);
        $noise = (($monday * 37) % 101) - 50;
        $base = 900.0 + 2.0 * $i + 150.0 * sin(2.0 * M_PI * $w / 52.0) + $noise;
        $history[] = ['monday' => $monday, 'hours' => $base * $cal->week($monday)->demandFactor];
        $i++;
    }
    return $history;
}

if (PHP_SAPI === 'cli' && realpath($argv[0]) === __FILE__) {
    $calendar = buildCalendar();
    $today = Day::of(2026, 12, 7);
    $signals = new Signals(1.35, 0.20, 1.20); // pre-Christmas rush
    $pricer = new CapacityPricer(new Config(), $calendar, $signals, $today, buildHistory($calendar));

    printf("Yieldwerk plan, today %s, scarcity index %.3f\n\n", Day::format($today), $signals->scarcity());
    printf("%-8s  %-10s  %-16s  %8s  %8s  %5s  %6s\n",
        'Week', 'Monday', 'Holiday', 'Capacity', 'Forecast', 'Util', 'Markup');
    $monday = Day::mondayOf($today);
    for ($k = 0; $k < 56; $k++, $monday += 7) {
        $e = $pricer->holidays($monday);
        $util = $pricer->utilization($monday);
        $markup = $pricer->markup($util);
        printf("%-8s  %-10s  %-16s  %8.0f  %8.0f  %5.2f  %5.1f%%  %s\n",
            Day::isoLabel($monday), Day::format($monday), implode(', ', $e->names),
            $pricer->capacity($monday), $pricer->forecast($monday), $util, $markup,
            str_repeat('#', (int) floor($markup / 2.0)));
    }

    printf("\nExample quotes for a part with production cost 2400.00 EUR\n\n");
    printf("%-10s  %-16s  %10s  %10s  %10s\n", 'Delivery', 'Holiday', 'express', 'standard', 'flexible');
    foreach ([Day::of(2026, 12, 23), Day::of(2027, 2, 10), Day::of(2027, 3, 17), Day::of(2027, 8, 11)] as $d) {
        $names = implode(', ', $pricer->holidays(Day::mondayOf($d))->names);
        printf("%-10s  %-16s", Day::format($d), $names);
        foreach (['express', 'standard', 'flexible'] as $lt) {
            printf("  %10.2f", $pricer->quote(2400.0, $d, $lt)->price);
        }
        printf("\n");
    }

    printf("\nPurchasing power parity: same part, delivered 2027-03-17, standard delivery\n\n");
    printf("%-7s  %11s  %10s  %6s  %10s\n", 'Country', 'Price level', 'PPP factor', 'Markup', 'Price');
    $cfg = new Config();
    foreach (['DE', 'FR', 'PL', 'PT', ''] as $c) {
        $q = $pricer->quote(2400.0, Day::of(2027, 3, 17), 'standard', $c);
        $level = $c === '' ? '-' : sprintf('%.0f', $cfg->priceLevels[$c]);
        printf("%-7s  %11s  %10.3f  %5.1f%%  %10.2f\n",
            $c === '' ? '(off)' : $c, $level, $pricer->pppFactor($c), $q->markup, $q->price);
    }
}
