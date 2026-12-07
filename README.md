# Yieldwerk

*Margins that move with your machines.*

**Yieldwerk adjusts margins automatically to how busy our manufacturing partners are, including holidays such as the August shutdown, Christmas and Chinese New Year.**

The same program is written four times, in **PHP**, **Rust**, **Go** and **C#**. All four versions use the same logic, are fed the same example data and print the same result down to the last digit. You can pick whichever language fits your system.

---

## Why "Yieldwerk"?

The name packs three meanings of *yield* into one word, plus the German word *Werk*:

| Part | Meaning | Why it fits |
|---|---|---|
| **Yield** (economics) | *Yield management*: the pricing technique airlines and hotels use | This is exactly what the library does, applied to factories |
| **Yield** (manufacturing) | The *output* of a production process, e.g. "a yield of 98 %" | We are pricing production output |
| **Yield** (traffic) | The road sign that means *give way* | Our prices give way when machines are idle and stand firm when they are busy |
| **Werk** (German) | *Factory* or *works*, as in *Stahlwerk* (steelworks) | It is all about factories. It also sounds like *work*: making your yield work for you |

In short: **Yieldwerk is yield management for the factory floor.**

---

## 1. What problem does this solve?

Imagine a company that does not own factories itself. It sends every order to a network of partner factories. A customer asks for a price, we calculate our cost and add a **markup** (our margin) on top.

How large should that markup be? The answer changes over the year:

- **When partners are busy**, free machine time is rare. If we accept a job anyway, we may need to pay for overtime or a more expensive partner. Customers also accept higher prices because alternatives are hard to find. → **Higher markup.**
- **When partners are idle**, machines stand still and earn nothing. A slightly cheaper offer helps win the order and keeps partners loyal. → **Lower markup.**

Holidays make this tricky:

| Holiday | Partner capacity | Customer demand |
|---|---|---|
| **August shutdown** (German factories close) | drops by 40 % | drops by 50 % (customers are on holiday too) |
| **Christmas** (22 Dec – 7 Jan) | drops by 75 % | drops by 70 % |
| **Chinese New Year** (about 3 weeks, date changes every year) | drops by 15 % (our partners in China) | does not change (our customers are in Europe) |

Christmas and August hit supply and demand **both**. Chinese New Year hits **only supply**, so that is when capacity becomes really scarce.

Airlines and hotels have done this for decades. A flight seat costs more when the plane is almost full. The technique is called **yield management** or **revenue management**. This project is a simple, transparent version of it for manufacturing.

---

## 2. The idea in one sentence

> **Markup = f(expected demand ÷ available capacity)**, where *f* rises as capacity gets tighter.

Everything else in the code exists to estimate *expected demand* and *available capacity* as well as possible, week by week.

---

## 3. Words you need to know

| Term | Meaning |
|---|---|
| **Capacity** | How many machine hours our partners can deliver in one week. Here: 1,450 hours in a normal week. |
| **Demand / forecast** | How many machine hours we expect customers to order in a week. A *forecast* is an educated guess about the future. |
| **Utilization** | Demand ÷ capacity. 0.70 means 70 % of the machines are busy. Above 1.00 means more work than machines. |
| **Markup** | Percentage we add on top of the cost. Cost 2,400 € with 25 % markup → price 3,000 €. |
| **Seasonality** | Patterns that repeat every year, e.g. more orders in spring than in autumn. |
| **ISO calendar week** | Weeks numbered 1 to 52 (sometimes 53), each starting on Monday. Example: `2027-W06`. |
| **Standard deviation (σ)** | A measure of how much values jump around their average. Small σ = predictable, large σ = noisy. |
| **Quantile** | The "80 % quantile" is the value that demand stays *below* in 80 % of all weeks. Planning with it builds in a safety buffer. |
| **Purchasing power parity (PPP)** | The idea that money buys different amounts in different countries. A coffee costs more in Paris than in Lisbon. |
| **Price level index** | A number that compares how expensive a country is. EU average = 100. Germany is about 109, Poland about 72. |
| **Interpolation** | Estimating a value between two known points by drawing a straight line between them. |
| **Exponential decay** | Something that shrinks by the same *proportion* every step, like a cup of coffee cooling down. |

---

## 4. How it works, step by step

The program looks at every week of the planning horizon and goes through five steps. A sixth step, purchasing power parity, adjusts the final price to the customer's country.

### Step 1: The holiday calendar

Each holiday is a list of date ranges plus two numbers: how much **capacity** it removes and how much **demand** it removes.

A holiday often covers only part of a week. Christmas starts on 22 December, a Tuesday in 2026. So the program looks at each working day (Monday to Friday) on its own and then takes the average:

```
Week starting Mon 21 Dec 2026:
  Mon 21  normal       capacity factor 1.00
  Tue 22  Christmas    capacity factor 0.25
  Wed 23  Christmas    capacity factor 0.25
  Thu 24  Christmas    capacity factor 0.25
  Fri 25  Christmas    capacity factor 0.25
  average = (1.00 + 4 × 0.25) / 5 = 0.40   →   1,450 h × 0.40 = 580 h
```

If two holidays overlap on the same day, their effects are multiplied. Holidays are written as date ranges, not as fixed week numbers, so a holiday can move every year and the program still finds the right weeks. Chinese New Year is the example of this.

### Step 2: Learning from the past (the forecast)

The program reads the past two years of weekly order volumes. In real life these come from the ERP system. In the example they are generated by a formula.

1. **Remove the known holiday effect.** If a past Christmas week had 300 hours and we know Christmas removes 70 % of demand, the "normal" value of that week would have been 300 ÷ 0.30 = 1,000 hours. This stops the model from mistaking a holiday for a seasonal pattern.
2. **Seasonal index.** For every calendar week (1 to 52) the program computes: *average demand in this week ÷ average demand overall*. A value of 1.07 for week 6 means "week 6 is normally 7 % busier than average".
3. **Current level.** The program divides recent weeks by their seasonal index and averages the last 8 weeks. This tells us how busy we are *these days*, which matters because the business grows.
4. **Spread.** It measures how much the values jump around (relative standard deviation, here about 5.7 %).

The forecast for a future week is then:

```
forecast = current level × seasonal index of that week × holiday demand factor
```

### Step 3: A safety buffer

A forecast is never exact. If we plan with the average, we are too optimistic in half of all weeks. So we plan with the **80 % quantile** instead:

```
planned demand = forecast × (1 + 0.8416 × spread)
```

The number 0.8416 comes from the normal distribution (the "bell curve"). It is how many standard deviations you need to cover 80 % of all cases.

### Step 4: Utilization, plus what partners tell us right now

```
utilization from forecast = planned demand ÷ capacity
```

The forecast only knows the past, but our partners tell us about the *present* every day. The program uses three of these signals:

| Signal | Example | Meaning |
|---|---|---|
| Lead time ratio | 1.35 | Partners currently quote 35 % longer delivery times than usual |
| Decline rate | 0.20 | 20 % of our requests are currently turned down (normal is about 10 %) |
| Response time ratio | 1.20 | Partners take 20 % longer to send a quote |

Each signal is translated into an "implied utilization", where normal behaviour equals 0.70. The three values are then combined into one **scarcity index** (here 0.896, so partners are clearly busier than normal).

These signals describe **today**. They say a lot about next week, but almost nothing about August. Their weight therefore shrinks with every week we look ahead:

```
signal weight = 0.4 × e^(−weeks ahead / 4)

  this week:         0.40
  in 4 weeks:        0.15
  in 9 weeks:        0.04
  in 6 months:       ≈ 0
```

```
utilization = (1 − signal weight) × utilization from forecast + signal weight × scarcity index
```

### Step 5: From utilization to markup

A **markup curve** turns utilization into a markup. It is a list of points, and between two points the program draws a straight line (linear interpolation):

| Utilization | Markup |
|---|---|
| 0.00 | 8 % |
| 0.50 | 12 % |
| 0.70 | 18 % |
| 0.85 | 25 % |
| 1.00 | 40 % |
| 1.20 | 60 % |

The curve becomes steeper towards the top. Going from 85 % to 100 % busy is much more painful than going from 50 % to 65 %, because there is no room left for surprises.

Finally the customer can choose a **delivery option**:

| Option | Effect on markup | Why |
|---|---|---|
| Express | × 1.15 | We have to push the job ahead of others |
| Standard | × 1.00 | |
| Flexible | × 0.95 | We can slot the job in wherever a gap appears, which smooths out peaks |

The markup always stays between 8 % and 60 %.

### Step 6: Purchasing power parity (the customer's country)

A machine shop in Poland works with a different budget than one in Germany, because prices and wages there are lower overall. If we charge everyone the German markup, we lose many Polish orders. If we charge everyone the Polish markup, we give away money in Germany.

Yieldwerk therefore scales the **markup** (never the cost) by the price level of the **delivery country**. The production cost is real money we pay to a partner, so it is never discounted. Only our margin adapts.

**1. How expensive is the country compared to home?**

```
relative price level = price level of the country ÷ price level of the reference country (Germany)

  Poland:   72 ÷ 109 = 0.661   (things cost about two thirds of German prices)
  France:  111 ÷ 109 = 1.018   (slightly more expensive than Germany)
```

**2. Follow that only halfway (dampening)**

Following the price level fully would cut the Polish markup by a third. That is too much: our partners' costs do not get cheaper just because the customer is in Poland. A **strength** of 0.5 means we follow price differences halfway:

```
PPP factor = 1 − strength × (1 − relative price level)

  Poland:  1 − 0.5 × (1 − 0.661) = 0.830   → markup × 0.83
  France:  1 − 0.5 × (1 − 1.018) = 1.009   → markup × 1.009
```

**3. Safety limits**

The factor always stays between **0.70** and **1.10**, so a country can never cut the markup by more than 30 % or raise it by more than 10 %. The minimum markup of 8 % also still applies.

**4. Switching it off**

If no country is passed (or an unknown one), the factor is 1.0. Use this for framework contracts, public tenders or any customer where everyone must get the same price.

The price levels in the example are Eurostat price level indices for household final consumption expenditure in 2024 (EU = 100): Germany 109, France 111, Poland 72, Portugal 87. They change slowly, so updating the table once a year is enough.

---

## 5. A worked example: Chinese New Year, week 6 of 2027

A customer wants a part with a production cost of **2,400 €**, delivered on **Wednesday, 10 February 2027**. That is week 2027-W06, in the middle of the Chinese New Year shutdown. Today is 7 December 2026.

| Step | Calculation | Result |
|---|---|---|
| Capacity | 1,450 h × 0.85 (15 % lost to Chinese New Year) | 1,232.5 h |
| Forecast | 1,054.6 h (level) × 1.071 (week 6 index) × 1.00 (no demand loss) | 1,129.9 h |
| Planned demand | 1,129.9 × (1 + 0.8416 × 0.0574) | 1,184.4 h |
| Utilization from forecast | 1,184.4 ÷ 1,232.5 | 0.961 |
| Signal weight | 0.4 × e^(−9/4), the week is 9 weeks ahead | 0.042 |
| Utilization | 0.958 × 0.961 + 0.042 × 0.896 | 0.958 |
| Markup | between 0.85 → 25 % and 1.00 → 40 %: 25 + (0.958 − 0.85) ÷ 0.15 × 15 | 35.8 % |
| Price (standard) | 2,400 € × 1.358 | **3,259.77 €** |
| Price (express) | markup 35.8 % × 1.15 = 41.2 % | **3,388.74 €** |
| Price (flexible) | markup 35.8 % × 0.95 = 34.0 % | **3,216.78 €** |

Compare the same part delivered in the August shutdown (week 32): utilization is only 0.57, the markup is 14 % and the standard price is **2,735.86 €**. The same part costs **524 € more** during Chinese New Year than in August, because our capacity is tight then while European demand is unchanged.

---

## 6. Reading the example output

Run any of the four programs and you get a plan for 56 weeks (see `example_output.txt`). Here is an excerpt:

```
Week      Monday      Holiday           Capacity  Forecast   Util  Markup
2026-W50  2026-12-07                        1450       989   0.79   22.1%  ###########
2026-W52  2026-12-21  Christmas              580       460   0.85   24.8%  ############
2026-W53  2026-12-28  Christmas              362       313   0.90   30.4%  ###############
2027-W06  2027-02-08  Chinese New Year      1232      1130   0.96   35.8%  #################
2027-W12  2027-03-22                        1450      1183   0.86   25.5%  ############
2027-W32  2027-08-09  Summer shutdown        870       470   0.57   14.0%  ######
```

The `#` bar shows the markup at a glance (one `#` per 2 %).

Things worth noticing:

- **Christmas is *not* the cheapest time.** Demand collapses, but capacity collapses even more (−75 % vs. −70 %). Between Christmas and New Year, the few open factories are actually busier than usual.
- **Chinese New Year is the most expensive time** in the year. European demand stays high, but part of the supply disappears.
- **August is the cheapest time.** Customers order much less (−50 %) and capacity shrinks less (−40 %). This is when an attractive offer can fill idle machines.
- **The first weeks follow the partner signals.** In week 50 the forecast alone would give 0.71, but partners are reporting long lead times, so the result is 0.79.

At the end, the output shows the same part (cost 2,400 €, delivery 17 March 2027) for different delivery countries:

```
Country  Price level  PPP factor  Markup       Price
DE               109       1.000   24.8%     2996.12
FR               111       1.009   25.1%     3001.59
PL                72       0.830   20.6%     2894.94
PT                87       0.899   22.3%     2935.96
(off)              -       1.000   24.8%     2996.12
```

A customer in Poland pays about 100 € less than one in Germany. The capacity situation is the same for both, so all of the difference comes from the country.

---

## 7. Running the code

No external libraries are needed in any language.

```bash
# PHP 8.1 or newer
php yieldwerk.php

# Rust (any recent version)
rustc -O --edition 2021 yieldwerk.rs
./yieldwerk

# Go 1.21 or newer
go run yieldwerk.go

# C# (.NET 8 or newer)
dotnet run
```

To check that all four versions agree:

```bash
php yieldwerk.php  > a.txt
./yieldwerk        > b.txt
go run yieldwerk.go > c.txt
dotnet run         > d.txt
diff a.txt b.txt && diff a.txt c.txt && diff a.txt d.txt && echo "identical"
```

### Project files

| File | Content |
|---|---|
| `yieldwerk.php` | PHP version (classes, strict types) |
| `yieldwerk.rs` | Rust version (includes its own small date functions, because Rust's standard library has no calendar) |
| `yieldwerk.go` | Go version (uses the standard `time` package) |
| `Yieldwerk.cs` | C# version (records, `DateOnly` and the built-in `ISOWeek` class) |
| `Yieldwerk.csproj` | Project file that `dotnet run` needs for the C# version |
| `example_output.txt` | The full output of the example scenario |
| `README.md` | This document |

Every source file has the same structure, from top to bottom:

1. **Calendar helpers.** Dates are stored as a simple whole number: the days since 1 January 1970. That makes "add 7 days" or "is this day inside the range?" trivial.
2. **Holiday, WeekEffect, HolidayCalendar.** Step 1.
3. **Config, Signals, Quote.** All adjustable numbers live in `Config`.
4. **CapacityPricer.** Steps 2 to 6. Its main methods are `forecast`, `capacity`, `utilization`, `markup`, `pppFactor` and `quote`. The delivery country is the last, optional argument of `quote`.
5. **Example scenario.** Builds the calendar, creates the history, prints the plan.

---

## 8. Adapting it to real life

### Data you need

| Data | Source | Replaces in the example |
|---|---|---|
| Weekly order volume (machine hours or order value) for the past 2+ years | ERP / order database | `buildHistory()` (`BuildHistory()` in C#) |
| Total partner capacity per week | Partner master data, audits | `Config.baseCapacity` |
| Holiday dates, especially Chinese New Year | Calendar, partner announcements | `buildCalendar()` (`BuildCalendar()` in C#) |
| Price level index per delivery country | Eurostat (dataset `prc_ppp_ind`) or World Bank | `Config.priceLevels` |
| Lead times, decline rate, response times | Quote and RFQ system | `Signals` |

### Numbers you can tune (all in `Config`)

| Parameter | Default | Raise it if … |
|---|---|---|
| `baseCapacity` | 1,450 h | your partner network grows |
| `levelWindow` | 8 weeks | demand is noisy and you want a calmer level |
| `z` | 0.8416 (80 %) | running out of capacity is very expensive (e.g. 1.2816 = 90 %) |
| `signalWeight` | 0.4 | you trust your partner signals more than the forecast |
| `signalDecayWeeks` | 4 | your partner signals stay valid for longer |
| `markupCurve` | 8 % … 60 % | the market accepts higher prices when capacity is short |
| `leadTimeFactor` | 1.15 / 1.00 / 0.95 | you want to reward flexibility more strongly |
| `pppStrength` | 0.5 | you want prices to follow each country's price level more closely (0 switches PPP off everywhere) |
| `pppMinFactor` / `pppMaxFactor` | 0.70 / 1.10 | you are willing to give larger country discounts or charge larger premiums |
| `referenceCountry` | DE | your "home prices" are set for another country |

The capacity and demand losses for each holiday are set in `buildCalendar()`. The best way to set them is to look at what actually happened in the last two years.

### How to check whether it works

Track every quote: the offered markup and whether the customer accepted. After a few months you will see whether the curve is too greedy (many rejections at high utilization) or too timid (almost everything accepted, even at 35 %). Then adjust the curve points.

---

## 9. Limits and next steps

This is deliberately a **starter version**. It is simple enough to explain to a customer or an auditor. Its known limits:

- **One pool of capacity.** In reality, a CNC milling hour and a 3D printing hour are not interchangeable. Next step: one capacity pool per manufacturing process and region.
- **The markup curve is set by hand.** A more advanced method computes a **bid price** (the value of one more hour of capacity) with linear programming. It replaces the fixed curve with a price that follows from the actual bottleneck. The open-source solver *HiGHS* is available for PHP, Rust, Go and C#.
- **No learning about customers.** Some customers are price-sensitive, others are not. A **multi-armed bandit** (e.g. Thompson sampling) can test slightly different markups and learn from the accept/reject decisions.
- **The forecast is simple.** With more data, methods such as SARIMAX or Prophet can capture trends and holidays more precisely.
- **PPP arbitrage.** A large company could order through a subsidiary in a cheaper country. Always use the **delivery country**, not the billing address, and check it against the shipping documents.
- **PPP and equal treatment.** In public tenders and some framework contracts, different prices by country may not be allowed. Pass no country for these customers.
- **Fairness.** Prices that change every week can confuse loyal customers. Consider guaranteeing prices for framework contracts and applying dynamic markups only to one-off orders.

---

## Glossary of the example numbers

| Value | Where it comes from |
|---|---|
| 1,450 h | assumed total weekly partner capacity |
| 1,054.6 h | current demand level, learned from the last 8 weeks of history |
| 5.7 % | relative spread of demand, learned from history |
| 0.896 | scarcity index from today's partner signals (normal = 0.70) |
| Chinese New Year 2027 | 29 Jan – 17 Feb 2027 (New Year's Day: 6 Feb 2027) |

---

## License

Copyright (c) 2026 Nick Dinges. Released under the [MIT License](LICENSE).
