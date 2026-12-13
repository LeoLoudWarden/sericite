use crate::accounting::Meter;
use crate::error::Error;
use crate::heap::Handle;
use crate::output::{PrintJob, TextRenderSink};
use crate::value::{Contract, Value};

fn render_schema_shape(
    schema: Handle,
    label: Option<&str>,
    record: bool,
    meter: &mut Meter<'_>,
) -> Result<String, Error> {
    let mut sink = TextRenderSink::new(meter)?;
    let mut job = match PrintJob::render(Value::Schema(schema), meter, false) {
        Ok(job) => job,
        Err(error) => {
            sink.abort(meter)?;
            return Err(error);
        }
    };
    let rendered = (|| {
        loop {
            if job.step(&mut sink, meter)? == crate::job::Progress::Done(()) {
                break;
            }
        }
        let handle = sink.take_output()?;
        let rendered = meter.string(handle)?.as_bytes().to_vec();
        meter.release(handle)?;
        Ok::<_, Error>(rendered)
    })();
    let rendered = match rendered {
        Ok(rendered) => rendered,
        Err(error) => {
            let job_result = job.abort(meter);
            let sink_result = sink.abort(meter);
            job_result.and(sink_result)?;
            return Err(error);
        }
    };
    let mut text = String::new();
    if record {
        text.push_str("record ");
    }
    if let Some(label) = label {
        text.push_str(label);
        text.push(' ');
    }
    if rendered.starts_with(b"schema(") && rendered.ends_with(b")") {
        text.push('{');
        for byte in &rendered[7..rendered.len() - 1] {
            meter.work(1)?;
            text.push(char::from(*byte));
        }
        text.push('}');
    } else {
        for byte in rendered {
            meter.work(1)?;
            text.push(char::from(byte));
        }
    }
    Ok(text)
}

pub(crate) fn contract_text(
    contract: Contract,
    label: Option<&str>,
    meter: &mut Meter<'_>,
) -> Result<String, Error> {
    match contract {
        Contract::Tag(tag) => Ok(tag.name().to_owned()),
        Contract::Schema(schema) => render_schema_shape(schema, label, false, meter),
    }
}

pub(crate) fn record_text(
    record: Handle,
    label: Option<&str>,
    meter: &mut Meter<'_>,
) -> Result<String, Error> {
    let schema = meter.record(record)?.schema;
    render_schema_shape(schema, label, true, meter)
}

pub(crate) fn value_type(value: Value) -> &'static str {
    match value {
        Value::None => "None",
        Value::Bool(_) => "bool",
        Value::BigInt(_) => "int",
        Value::Float(_) => "float",
        Value::String(_) => "str",
        Value::List(_) => "list",
        Value::Tuple(_) => "tuple",
        Value::Dict(_) => "dict",
        Value::Function(_) => "function",
        Value::Schema(_) => "schema",
        Value::Record(_) => "record",
        Value::Module(_) => "module",
        Value::Vm(_) => "VM",
        Value::Vfs(_) => "VFS",
    }
}

pub(crate) fn string_text(handle: Handle, meter: &mut Meter<'_>) -> Result<String, Error> {
    let mut output = String::new();
    for index in 0..meter.string(handle)?.as_bytes().len() {
        let byte = meter.string(handle)?.as_bytes()[index];
        meter.work(1)?;
        output.push(char::from(byte));
    }
    Ok(output)
}

pub(crate) fn contract_violation(
    location: &str,
    contract: Contract,
    label: Option<&str>,
    actual: Value,
    meter: &mut Meter<'_>,
) -> Result<Error, Error> {
    let expected = contract_text(contract, label, meter)?;
    Ok(Error::contract_diagnostic(format!(
        "{location}: expected {expected}, got {}",
        value_type(actual)
    )))
}

pub(crate) fn missing_attribute(
    record: Handle,
    label: Option<&str>,
    field: &str,
    meter: &mut Meter<'_>,
) -> Result<Error, Error> {
    let record = record_text(record, label, meter)?;
    Ok(Error::attribute_diagnostic(format!(
        "{record} has no field '{field}'"
    )))
}
