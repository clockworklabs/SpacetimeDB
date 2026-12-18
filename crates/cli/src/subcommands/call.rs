use crate::api::ClientApi;
use crate::common_args;
use crate::config::Config;
use crate::edit_distance::{edit_distance, find_best_match_for_name};
use crate::subcommands::db_arg_resolution::{load_config_db_targets, resolve_optional_database_parts};
use crate::util::UNSTABLE_WARNING;
use crate::util::{database_identity, get_auth_header, IfLoggedOut};
use anyhow::{bail, Context, Error};
use clap::{Arg, ArgMatches};
use convert_case::{Case, Casing};
use core::ops::Deref;
use itertools::Itertools;
use spacetimedb_lib::sats::{self, AlgebraicType, Typespace};
use spacetimedb_lib::{Identity, ProductTypeElement};
use spacetimedb_schema::def::{ModuleDef, ProcedureDef, ReducerDef};
use std::fmt::Write;

pub fn cli() -> clap::Command {
    clap::Command::new("call")
        .about(format!(
            "Invokes a function (reducer or procedure) in a database. {UNSTABLE_WARNING}"
        ))
        .arg(
            Arg::new("call_parts")
                .help("Call arguments: [DATABASE] <FUNCTION_NAME> [ARGUMENTS...]")
                .num_args(1..),
        )
        .arg(common_args::server().help("The nickname, host name or URL of the server hosting the database"))
        .arg(common_args::anonymous())
        .arg(common_args::yes())
        .arg(
            Arg::new("no_config")
                .long("no-config")
                .action(clap::ArgAction::SetTrue)
                .help("Ignore spacetime.json configuration"),
        )
        .after_help("Run `spacetime help call` for more detailed information.\n")
}

enum CallDef<'a> {
    Reducer(&'a ReducerDef),
    Procedure(&'a ProcedureDef),
}

impl<'a> CallDef<'a> {
    fn params(&self) -> &'a sats::ProductType {
        match self {
            CallDef::Reducer(r) => &r.params,
            CallDef::Procedure(p) => &p.params,
        }
    }
    fn kind(&self) -> &str {
        match self {
            CallDef::Reducer(_) => "reducer",
            CallDef::Procedure(_) => "procedure",
        }
    }
}

pub async fn exec(config: Config, args: &ArgMatches) -> Result<(), Error> {
    eprintln!("{UNSTABLE_WARNING}\n");
    let server = args.get_one::<String>("server").map(|s| s.as_ref());
    let force = args.get_flag("force");
    let anon_identity = args.get_flag("anon_identity");
    let no_config = args.get_flag("no_config");

    let raw_parts: Vec<String> = args
        .get_many::<String>("call_parts")
        .map(|vals| vals.cloned().collect())
        .unwrap_or_default();

    let config_targets = load_config_db_targets(no_config)?;
    let resolved = resolve_optional_database_parts(
        &raw_parts,
        config_targets.as_deref(),
        "function_name",
        "spacetime call [database] <function_name> <arguments>... (or --no-config for legacy behavior)",
    )?;
    let reducer_procedure_name = resolved
        .remaining_args
        .first()
        .ok_or_else(|| anyhow::anyhow!("internal error: function_name should be present after argument resolution"))?;
    let call_arguments = resolved.remaining_args.iter().skip(1);
    let resolved_server = server.or(resolved.server.as_deref());

    let mut config = config;
    let conn = crate::api::Connection {
        host: config.get_host_url(resolved_server)?,
        auth_header: get_auth_header(
            &mut config,
            anon_identity,
            IfLoggedOut::LogIn {
                server: resolved_server,
                interactive: !force,
            },
        )
        .await?,
        database_identity: database_identity(&config, &resolved.database, resolved_server).await?,
        database: resolved.database.clone(),
    };
    let api = ClientApi::new(conn);

    let database_identity = api.con.database_identity;
    let database = &api.con.database;

    let module_def: ModuleDef = api.module_def().await?.try_into()?;

    // Dot-qualified names (e.g. `lib.my_reducer`) route to submodules.
    // Keep the owning module def around: type refs in the params must be
    // resolved against the owning module's typespace, not the consumer's.
    let (call_def, owning_def) = match module_def.reducer_by_name_with_module(reducer_procedure_name) {
        Some((_, reducer_def, owning_def)) => (CallDef::Reducer(reducer_def), owning_def),
        None => match module_def.procedure_by_name_with_module(reducer_procedure_name) {
            Some((_, procedure_def, owning_def)) => (CallDef::Procedure(procedure_def), owning_def),
            None => {
                return Err(anyhow::Error::msg(no_such_reducer_or_procedure(
                    &database_identity,
                    database,
                    reducer_procedure_name,
                    &module_def,
                )));
            }
        },
    };

    // String quote any arguments that should be quoted
    let arguments = call_arguments
        .zip(&call_def.params().elements)
        .map(|(argument, element)| match &element.algebraic_type {
            // Accept a hex-ish string as an [Identity] parameter.
            AlgebraicType::Product(p) if p.is_identity() => {
                let argument = argument.trim_matches('"');
                match argument.as_bytes() {
                    [b'0', b'x', ..] => format!("[\"{argument}\"]"),
                    [b'c', b'2', b'0', b'0', ..] => format!("[\"0x{argument}\"]"),
                    _ => argument.to_string(),
                }
            }
            // Accept a `FileRef`'s text form, with or without `0x`, as an Identity's is accepted.
            AlgebraicType::Product(p) if p.is_file_ref() => {
                let argument = argument.trim_matches('"');
                match argument.as_bytes() {
                    [b'0', b'x', ..] => format!("[\"{argument}\"]"),
                    hex if hex.len() == 64 && hex.iter().all(u8::is_ascii_hexdigit) => format!("[\"0x{argument}\"]"),
                    _ => argument.to_string(),
                }
            }
            // Accept a `FileId` in hex after `0x`, as SQL prints it, or as a decimal integer.
            AlgebraicType::Product(p) if p.is_file_id() => {
                let argument = argument.trim_matches('"');
                let id = match argument.strip_prefix("0x") {
                    Some(hex) => u128::from_str_radix(hex, 16),
                    None => argument.parse(),
                };
                match id {
                    Ok(id) => format!("[{id}]"),
                    Err(_) => argument.to_string(),
                }
            }
            AlgebraicType::String if !argument.starts_with('\"') || !argument.ends_with('\"') => {
                format!("\"{argument}\"")
            }
            _ => argument.to_string(),
        });

    let arg_json = format!("[{}]", arguments.format(", "));
    let res = api.call(reducer_procedure_name, arg_json).await?;

    if let Err(e) = res.error_for_status_ref() {
        let Ok(response_text) = res.text().await else {
            // Cannot give a better error than this if we don't know what the problem is.
            bail!(e);
        };

        let error = Err(e).context(format!("Response text: {response_text}"));

        let error_msg =
            if response_text.starts_with("no such reducer") || response_text.starts_with("no such procedure") {
                no_such_reducer_or_procedure(&database_identity, database, reducer_procedure_name, &module_def)
            } else if response_text.starts_with("invalid arguments") {
                invalid_arguments(
                    &database_identity,
                    database,
                    &response_text,
                    owning_def.typespace(),
                    reducer_procedure_name,
                    call_def,
                )
            } else {
                return error;
            };

        return error.context(error_msg);
    }

    if let CallDef::Procedure(_) = call_def {
        let body = res.text().await?;
        println!("{body}");
    }

    Ok(())
}

/// Returns an error message for when `reducer` is called with wrong arguments.
///
/// `full_name` is the (possibly dot-qualified) name the user invoked.
fn invalid_arguments(
    identity: &Identity,
    db: &str,
    text: &str,
    typespace: &Typespace,
    full_name: &str,
    call_def: CallDef,
) -> String {
    let mut error = format!(
        "Invalid arguments provided for {} `{}` for database `{}` resolving to identity `{}`.",
        call_def.kind(),
        full_name,
        db,
        identity
    );

    if let Some((actual, expected)) = find_actual_expected(text).filter(|(a, e)| a != e) {
        write!(
            error,
            "\n\n{expected} parameters were expected, but {actual} were provided."
        )
        .unwrap();
    }

    write!(
        error,
        "\n\nThe {} has the following signature:\n\t{}",
        call_def.kind(),
        CallSignature {
            name: full_name,
            call: typespace.with_type(&call_def)
        }
    )
    .unwrap();

    error
}

/// Parse actual/expected parameter numbers from the invalid args response text.
fn find_actual_expected(text: &str) -> Option<(usize, usize)> {
    let (_, x) = split_at_first_substring(text, "invalid length")?;
    let (x, y) = split_at_first_substring(x, "args for test with")?;
    let (x, _) = split_at_first_substring(x, ",")?;
    let (y, _) = split_at_first_substring(y, "elements")?;
    let actual: usize = x.trim().parse().ok()?;
    let expected: usize = y.trim().parse().ok()?;
    Some((actual, expected))
}

/// Returns a tuple with
/// - everything after the first `substring`
/// - and anything before it.
fn split_at_first_substring<'t>(text: &'t str, substring: &str) -> Option<(&'t str, &'t str)> {
    text.find(substring)
        .map(|pos| (&text[..pos], &text[pos + substring.len()..]))
}

/// Provided the `schema_json` for the database,
/// returns the signature for a reducer OR procedure with `name`.
struct CallSignature<'a> {
    name: &'a str,
    call: sats::WithTypespace<'a, CallDef<'a>>,
}
impl std::fmt::Display for CallSignature<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let call_def = self.call.ty();
        let typespace = self.call.typespace();

        write!(f, "{}(", self.name)?;

        // Print the arguments to `args`.
        let mut comma = false;
        for arg in &*call_def.params().elements {
            if comma {
                write!(f, ", ")?;
            }
            comma = true;
            if let Some(name) = arg.name() {
                write!(f, "{}: ", name.deref().to_case(Case::Snake))?;
            }
            write_type::write_type(typespace, f, &arg.algebraic_type)?;
        }

        write!(f, ")")
    }
}

/// Returns an error message for when `reducer` or `procedure` does not exist in `db`.
fn no_such_reducer_or_procedure(database_identity: &Identity, db: &str, name: &str, module_def: &ModuleDef) -> String {
    let mut error = format!(
        "No such reducer OR procedure `{name}` for database `{db}` resolving to identity `{database_identity}`."
    );

    add_reducer_procedure_ctx_to_err(&mut error, module_def, name);

    error
}

const CALL_PRINT_LIMIT: usize = 10;

/// Provided the schema for the database,
/// decorate `error` with more helpful info about reducers and procedures.
///
/// Reducers and procedures from submodules are listed under their
/// full dot-qualified names (e.g. `lib.my_reducer`).
fn add_reducer_procedure_ctx_to_err(error: &mut String, module_def: &ModuleDef, reducer_name: &str) {
    let reducer_names = module_def
        .all_reducers_with_prefix()
        .into_iter()
        .filter(|(_, _, r)| r.lifecycle.is_none())
        .map(|(_, _, r)| r.name.to_string())
        .collect::<Vec<_>>();
    let reducers = reducer_names.iter().map(String::as_str).collect::<Vec<_>>();

    let procedure_names = module_def
        .all_procedures_with_prefix()
        .into_iter()
        .map(|(prefix, _, p)| format!("{prefix}{}", &*p.name))
        .collect::<Vec<_>>();
    let procedures = procedure_names.iter().map(String::as_str).collect::<Vec<_>>();

    if let Some(best) = find_best_match_for_name(&reducers, reducer_name, None) {
        write!(error, "\n\nA reducer with a similar name exists: `{best}`").unwrap();
    } else if let Some(best) = find_best_match_for_name(&procedures, reducer_name, None) {
        write!(error, "\n\nA procedure with a similar name exists: `{best}`").unwrap();
    } else {
        let mut list_similar = |mut list: Vec<&str>, name: &str, kind: &str| {
            if list.is_empty() {
                write!(error, "\n\nThe database has no {kind}s.").unwrap();
                return;
            }
            list.sort_by_key(|candidate| edit_distance(name, candidate, usize::MAX));

            // Don't spam the user with too many entries.
            let too_many_to_show = list.len() > CALL_PRINT_LIMIT;
            let diff = list.len().abs_diff(CALL_PRINT_LIMIT);
            list.truncate(CALL_PRINT_LIMIT);

            // List them.
            write!(error, "\n\nHere are some existing {kind}s:").unwrap();
            for candidate in list {
                write!(error, "\n- {candidate}").unwrap();
            }

            // When somewhere not listed, note that are more.
            if too_many_to_show {
                let plural = if diff == 1 { "" } else { "s" };
                write!(error, "\n... ({diff} {kind}{plural} not shown)").unwrap();
            }
        };

        list_similar(reducers, reducer_name, "reducer");
        list_similar(procedures, reducer_name, "procedure");
    }
}

// this is an old version of code in generate::rust that got
// refactored, but reducer_signature() was using it
// TODO: port reducer_signature() to use AlgebraicTypeUse et al, somehow.
mod write_type {
    use super::*;
    use sats::ArrayType;
    use spacetimedb_lib::ProductType;
    use std::fmt;

    pub fn write_type<W: fmt::Write>(typespace: &Typespace, out: &mut W, ty: &AlgebraicType) -> fmt::Result {
        match ty {
            p if p.is_identity() => write!(out, "Identity")?,
            p if p.is_connection_id() => write!(out, "ConnectionId")?,
            p if p.is_file_ref() => write!(out, "FileRef")?,
            p if p.is_file_id() => write!(out, "FileId")?,
            p if p.is_schedule_at() => write!(out, "ScheduleAt")?,
            AlgebraicType::Sum(sum_type) => {
                if let Some(inner_ty) = sum_type.as_option() {
                    write!(out, "Option<")?;
                    write_type(typespace, out, inner_ty)?;
                    write!(out, ">")?;
                } else {
                    write!(out, "enum ")?;
                    print_comma_sep_braced(out, &sum_type.variants, |out: &mut W, elem: &_| {
                        if let Some(name) = &elem.name {
                            write!(out, "{name}: ")?;
                        }
                        write_type(typespace, out, &elem.algebraic_type)
                    })?;
                }
            }
            AlgebraicType::Product(ProductType { elements }) => {
                print_comma_sep_braced(out, elements, |out: &mut W, elem: &ProductTypeElement| {
                    if let Some(name) = &elem.name {
                        write!(out, "{name}: ")?;
                    }
                    write_type(typespace, out, &elem.algebraic_type)
                })?;
            }
            AlgebraicType::Bool => write!(out, "bool")?,
            AlgebraicType::I8 => write!(out, "i8")?,
            AlgebraicType::U8 => write!(out, "u8")?,
            AlgebraicType::I16 => write!(out, "i16")?,
            AlgebraicType::U16 => write!(out, "u16")?,
            AlgebraicType::I32 => write!(out, "i32")?,
            AlgebraicType::U32 => write!(out, "u32")?,
            AlgebraicType::I64 => write!(out, "i64")?,
            AlgebraicType::U64 => write!(out, "u64")?,
            AlgebraicType::I128 => write!(out, "i128")?,
            AlgebraicType::U128 => write!(out, "u128")?,
            AlgebraicType::I256 => write!(out, "i256")?,
            AlgebraicType::U256 => write!(out, "u256")?,
            AlgebraicType::F32 => write!(out, "f32")?,
            AlgebraicType::F64 => write!(out, "f64")?,
            AlgebraicType::String => write!(out, "String")?,
            AlgebraicType::Array(ArrayType { elem_ty }) => {
                write!(out, "Vec<")?;
                write_type(typespace, out, elem_ty)?;
                write!(out, ">")?;
            }
            AlgebraicType::Ref(r) => {
                write_type(typespace, out, &typespace[*r])?;
            }
        }
        Ok(())
    }

    fn print_comma_sep_braced<W: fmt::Write, T>(
        out: &mut W,
        elems: &[T],
        on: impl Fn(&mut W, &T) -> fmt::Result,
    ) -> fmt::Result {
        write!(out, "{{")?;

        let mut iter = elems.iter();

        // First factor.
        if let Some(elem) = iter.next() {
            write!(out, " ")?;
            on(out, elem)?;
        }
        // Other factors.
        for elem in iter {
            write!(out, ", ")?;
            on(out, elem)?;
        }

        if !elems.is_empty() {
            write!(out, " ")?;
        }

        write!(out, "}}")?;

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    // Resolution tests live in db_arg_resolution.rs
}
