//! Count records or compute decimal statistics without converting through f64.
use super::{
    ArgSpec, Budget, CliStop, CommandSpec, Error, Format, Output, OutputSpec, Publication,
    Redactor, ResolvedInvocation, ResultOf, Value, count, document, stream,
};
use num_bigint::{BigInt, Sign};
use std::collections::{BTreeMap, HashMap};

pub(super) fn spec(raw: &OutputSpec) -> CommandSpec {
    stream::inputs(
        super::filters(CommandSpec::new(["summarize"]))
            .about("Count rows. Add --number for sum, min, max and mean. Emits data events and a collection result. Exports default to a JSON array")
            .reference_note("Filter first. Groups follow first appearance. Strings and numbers are distinct keys. \
                Use JSON numbers or decimal strings (up to 4096 bytes) in JSON number syntax. \
                At most 1024 significant digits and normalized exponent ±1024. \
                Sum, min and max are exact. Mean rounds ties to even. Empty input gives count and sum zero with null extrema and mean, or no groups with --group-by.")
            .arg(stream::to_arg())
            .arg(ArgSpec::option("--group-by", "PATH").repeatable().about("Group by a scalar [one group]"))
            .arg(ArgSpec::option("--number", "PATH").about("Numeric field or decimal string [count only]"))
            .arg(ArgSpec::option("--scale", "N").integer_in(0..=128).about("Mean decimal places [6]"))
            .arg(Publication::arg())
            .arg(Publication::replace()),
        "summarize",
        raw,
        |s| s.optional(["group_by", "number", "scale", "output_file", "replace","to","where_has","where_missing"]).group(super::filter_group()),
    )
}

pub(super) struct Summary {
    source: stream::Input,
    output: Publication,
    filters: Vec<super::Step>,
    format: Format,
    group: Vec<String>,
    number: Option<String>,
    scale: u32,
    redactor: Redactor,
}

impl Summary {
    pub(super) fn bind(a: &ResolvedInvocation) -> Result<Self, CliStop> {
        let path = |id, name| {
            a.optional_text(id)?
                .map(|s| document::checked_path(name, s))
                .transpose()
        };
        let number = path("number", "--number")?;
        let scale = a.optional_integer("scale")?;
        if scale.is_some() && number.is_none() {
            return Err(CliStop::invalid_argument(
                "No mean to round",
                "Use --scale with --number",
            ));
        }
        Ok(Self {
            source: stream::Input::bind(a)?,
            output: Publication::bind(a)?,
            filters: super::filter_steps(a)?,
            format: document::output_format(a)?,
            group: a
                .texts("group_by")?
                .into_iter()
                .map(|s| document::checked_path("--group-by", s))
                .collect::<Result<_, _>>()?,
            number,
            scale: scale.unwrap_or(6),
            redactor: crate::names::Names::from_invocation(a)?.redactor(),
        })
    }

    pub(super) fn run(self, budget: &mut Budget, required: Option<usize>) -> ResultOf<Output> {
        let mut groups = Vec::new();
        let mut index = HashMap::new();
        if self.group.is_empty() {
            groups.push((None, Stats::default()));
        }
        self.source.visit(&self.output, budget, |row| {
            let read = |path: &str| document::read::selected(row, path, &self.redactor);
            for step in &self.filters {
                if !step.accepts(row, "", &self.redactor)? {
                    return Ok(());
                }
            }
            let i = if self.group.is_empty() {
                0
            } else {
                let fields = self
                    .group
                    .iter()
                    .map(|path| read(path).cloned())
                    .collect::<ResultOf<Vec<_>>>()?;
                let key = fields.iter().map(Key::of).collect::<ResultOf<Vec<_>>>()?;
                *index.entry(key).or_insert_with(|| {
                    groups.push((Some(Value::Array(fields)), Stats::default()));
                    groups.len() - 1
                })
            };
            let stats = &mut groups[i].1;
            if let Some(path) = &self.number {
                stats
                    .add(read(path)?)
                    .map_err(|e| e.field("path", path.as_str()))?;
            }
            stats.count += 1;
            Ok(())
        })?;
        count(required, groups.len())?;
        let rows: Vec<_> = groups
            .into_iter()
            .map(|(key, stats)| stats.row(key, self.number.is_some(), self.scale))
            .collect();
        if matches!(self.output, Publication::Event) {
            return Ok(Output::Events(rows));
        }
        let mut bytes = Vec::new();
        match self.format {
            Format::JsonLines => {
                for row in rows {
                    bytes.extend(document::encode(&row, Format::Json, "")?);
                }
            }
            Format::Table(table) => {
                let mut names = group_names(self.group.len());
                names.push("count".into());
                if self.number.is_some() {
                    names.extend(["sum", "min", "max", "mean"].map(String::from));
                }
                table.write_record(&mut bytes, &names)?;
                for row in rows {
                    let fields = row
                        .as_object()
                        .ok_or_else(|| super::invalid("Expected statistics"))?;
                    let cells = names
                        .iter()
                        .map(|k| match fields.get(k) {
                            Some(Value::Null) => Ok(String::new()),
                            Some(value) => document::read::scalar_text(value, k),
                            None => Err(super::invalid("Missing statistic")),
                        })
                        .collect::<ResultOf<Vec<_>>>()?;
                    table.write_record(&mut bytes, &cells)?;
                }
            }
            _ => bytes = document::encode(&Value::Array(rows), Format::Json, "")?,
        }
        Ok(Output::Bytes(self.output, bytes))
    }
}

#[derive(Hash, PartialEq, Eq)]
pub(super) enum Key {
    Null,
    Bool(bool),
    Text(String),
    Number((bool, String, i128)),
}

impl Key {
    pub(super) fn of(v: &Value) -> ResultOf<Self> {
        match v {
            Value::Null => Ok(Self::Null),
            Value::Bool(b) => Ok(Self::Bool(*b)),
            Value::String(s) => Ok(Self::Text(s.clone())),
            _ => v.decimal_parts().map(Self::Number).ok_or_else(|| {
                Error::runtime("invalid_group_key", "Expected a finite scalar group key")
            }),
        }
    }
}

fn group_names(n: usize) -> Vec<String> {
    if n == 1 {
        vec!["group".into()]
    } else {
        (1..=n).map(|i| format!("group_{i}")).collect()
    }
}

fn ten(power: u32) -> BigInt {
    BigInt::from(10).pow(power)
}

// One shared decimal scale per group, increased only when necessary.
#[derive(Default)]
struct Stats {
    count: u64,
    places: u32,
    sum: BigInt,
    bounds: Option<(BigInt, BigInt)>,
}

impl Stats {
    fn add(&mut self, value: &Value) -> ResultOf<()> {
        let (mut n, exp) = document::condition::decimal_parts(value)?;
        let shift = exp + i128::from(self.places);
        if shift < 0 {
            let increase = (-shift) as u32;
            let factor = ten(increase);
            self.sum *= &factor;
            if let Some((min, max)) = &mut self.bounds {
                *min *= &factor;
                *max *= &factor;
            }
            self.places += increase;
        } else if shift > 0 {
            n *= ten(shift as u32);
        }
        self.sum += &n;
        let (min, max) = self.bounds.get_or_insert_with(|| (n.clone(), n.clone()));
        if n < *min {
            *min = n;
        } else if n > *max {
            *max = n;
        }
        Ok(())
    }

    fn row(self, key: Option<Value>, numbers: bool, scale: u32) -> Value {
        let mut fields = BTreeMap::from([("count".to_owned(), Value::Unsigned(self.count))]);
        if let Some(Value::Array(keys)) = key {
            fields.extend(group_names(keys.len()).into_iter().zip(keys));
        }
        if numbers {
            fields.insert("sum".into(), decimal(&self.sum, self.places));
            let (min, max, mean) = match &self.bounds {
                None => (Value::Null, Value::Null, Value::Null),
                Some((min, max)) => {
                    let dividend = self.sum.magnitude() * ten(scale).magnitude();
                    let divisor = ten(self.places).magnitude() * self.count;
                    let mut q = &dividend / &divisor;
                    let twice = (dividend % &divisor) << 1usize;
                    if twice > divisor || (twice == divisor && q.bit(0)) {
                        q += 1_u32;
                    }
                    (
                        decimal(min, self.places),
                        decimal(max, self.places),
                        decimal(&BigInt::from_biguint(self.sum.sign(), q), scale),
                    )
                }
            };
            fields.extend([
                ("min".into(), min),
                ("max".into(), max),
                ("mean".into(), mean),
            ]);
        }
        Value::Object(fields)
    }
}

fn decimal(n: &BigInt, places: u32) -> Value {
    if places == 0 || n.sign() == Sign::NoSign {
        return Value::Number(n.to_string());
    }
    let mut text = format!("{:0width$}", n.magnitude(), width = places as usize + 1);
    text.insert(text.len() - places as usize, '.');
    if n.sign() == Sign::Minus {
        text.insert(0, '-');
    }
    Value::Number(text.trim_end_matches('0').trim_end_matches('.').into())
}
