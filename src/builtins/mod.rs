//! Table of built-in functions (C: xlftab.c), argument helpers (C: xlsubr.c)
//! and the evaluator-related built-ins (C: xlbfun.c, xlsys.c).
//!
//! A `Subr` gets its evaluated arguments (kept rooted on the stack by the
//! caller); an `FSubr` (special form) gets the unevaluated argument list.

pub mod hash;
mod list;
mod seq;
pub mod string;
mod sym;

use crate::control as c;
use crate::format;
use crate::interp::Interp;
use crate::io as io_;
use crate::number as n;
use crate::number::Num;
use crate::reader::{RM_HASH, RM_SEMI};
use crate::value::{LResult, Obj, Unwind, Value, error, fail};

pub type SubrFn = fn(&mut Interp, &[Value]) -> LResult;
pub type FSubrFn = fn(&mut Interp, Value) -> LResult;

#[derive(Clone, Copy)]
pub enum Kind {
    Subr(SubrFn),
    FSubr(FSubrFn),
}

pub struct Builtin {
    /// NIL-named entries (the read macros) are not installed in a symbol.
    pub name: Option<&'static str>,
    pub kind: Kind,
    /// C `SM`/`FM`: may return multiple values, so the evaluator leaves
    /// `Interp::results` as the function set it.
    pub mv: bool,
}

impl Builtin {
    const fn mv(mut self) -> Self {
        self.mv = true;
        self
    }
}

const fn subr(name: &'static str, f: SubrFn) -> Builtin {
    Builtin {
        name: Some(name),
        kind: Kind::Subr(f),
        mv: false,
    }
}

const fn fsubr(name: &'static str, f: FSubrFn) -> Builtin {
    Builtin {
        name: Some(name),
        kind: Kind::FSubr(f),
        mv: false,
    }
}

/// An entry with no symbol: a read macro or a built-in method.
const fn read_macro(f: SubrFn) -> Builtin {
    Builtin {
        name: None,
        kind: Kind::Subr(f),
        mv: false,
    }
}

/// Built-in read macros as functions of (stream char): they return a list of the value read, or NIL.
macro_rules! rm_fns {
    ($($name:ident = $id:expr),*) => {$(
        fn $name(it: &mut Interp, args: &[Value]) -> LResult {
            let (strm, _) = two(args)?;
            match it.builtin_macro(strm, $id)? {
                Some(v) => Ok(it.cons(v, Value::Nil)),
                None => Ok(Value::Nil),
            }
        }
    )*};
}
rm_fns!(
    rm_hash = RM_HASH,
    rm_quote = 1,
    rm_dquote = 2,
    rm_bquote = 3,
    rm_comma = 4,
    rm_lpar = 5,
    rm_rpar = 6,
    rm_semi = RM_SEMI
);

pub static TABLE: &[Builtin] = &[
    // The reader dispatches these natively (see reader.rs); their ids must stay 0..=7.
    read_macro(rm_hash),
    read_macro(rm_quote),
    read_macro(rm_dquote),
    read_macro(rm_bquote),
    read_macro(rm_comma),
    read_macro(rm_lpar),
    read_macro(rm_rpar),
    read_macro(rm_semi),
    // Built-in methods (C xlobj.c); their ids are object::CLNEW..=OBPRIN1.
    read_macro(crate::object::clnew),
    read_macro(crate::object::clisnew),
    read_macro(crate::object::clanswer),
    read_macro(crate::object::obisnew),
    read_macro(crate::object::obclass),
    read_macro(crate::object::obshow),
    read_macro(crate::object::obprin1),
    subr("OBJECTP", crate::object::objectp),
    subr("TYPEP", typep),
    subr("GETF", sym::getf),
    fsubr("PSETF", c::psetf),
    fsubr("TRACE", c::trace),
    fsubr("UNTRACE", c::untrace),
    fsubr("TIME", c::time).mv(),
    subr("GET-INTERNAL-RUN-TIME", internal_run_time),
    subr("GET-INTERNAL-REAL-TIME", internal_real_time),
    subr("MAKE-RANDOM-STATE", n::make_random_state),
    subr("TOP-LEVEL", crate::debug::top_level),
    subr("CLEAN-UP", crate::debug::clean_up),
    subr("CONTINUE", crate::debug::continue_),
    subr("BREAK", crate::debug::break_),
    subr("CERROR", crate::debug::cerror),
    subr("BAKTRACE", crate::debug::baktrace),
    subr("PPRINT", crate::printer::pprint).mv(),
    subr("EVALHOOK", crate::debug::evalhook),
    subr("APPLYHOOK", crate::debug::applyhook),
    subr("TOP-LEVEL-LOOP", crate::debug::top_level_loop),
    subr("RESET-SYSTEM", crate::debug::reset_system),
    subr("SET-STACK-MARK", crate::debug::set_stack_mark),
    subr("DRIBBLE", io_::dribble),
    subr("SAVE", crate::image::save),
    subr("RESTORE", crate::image::restore),
    subr("PEEK", crate::debug::no_memory_access),
    subr("POKE", crate::debug::no_memory_access),
    subr("ADDRESS-OF", crate::debug::no_memory_access),
    subr("GENERIC", generic),
    fsubr("DEFSTRUCT", crate::structs::defstruct),
    subr("%STRUCT-TYPE-P", crate::structs::struct_type_p),
    subr("%MAKE-STRUCT", crate::structs::make_struct),
    subr("%COPY-STRUCT", crate::structs::copy_struct),
    subr("%STRUCT-REF", crate::structs::struct_ref),
    subr("%STRUCT-SET", crate::structs::struct_set),
    subr("SEND", crate::object::send).mv(),
    subr("SEND-SUPER", crate::object::send_super).mv(),
    // special forms (C xlcont.c)
    fsubr("QUOTE", c::quote),
    fsubr("FUNCTION", c::function),
    fsubr("BACKQUOTE", c::backquote),
    fsubr("LAMBDA", c::lambda),
    fsubr("SETQ", c::setq),
    fsubr("PSETQ", c::psetq),
    fsubr("SETF", c::setf),
    fsubr("DEFUN", c::defun),
    fsubr("DEFMACRO", c::defmacro),
    fsubr("DEFVAR", c::defvar),
    fsubr("DEFPARAMETER", c::defparameter),
    fsubr("DEFCONSTANT", c::defconstant),
    fsubr("COND", c::cond).mv(),
    fsubr("CASE", c::case).mv(),
    fsubr("AND", c::and).mv(),
    fsubr("OR", c::or).mv(),
    fsubr("IF", c::if_).mv(),
    fsubr("WHEN", c::when).mv(),
    fsubr("UNLESS", c::unless).mv(),
    fsubr("LET", c::let_par).mv(),
    fsubr("LET*", c::let_seq).mv(),
    fsubr("FLET", c::flet).mv(),
    fsubr("LABELS", c::labels).mv(),
    fsubr("MACROLET", c::macrolet).mv(),
    fsubr("PROGV", c::progv).mv(),
    fsubr("PROG", c::prog).mv(),
    fsubr("PROG*", c::prog_star).mv(),
    fsubr("PROGN", c::progn).mv(),
    fsubr("PROG1", c::prog1),
    fsubr("PROG2", c::prog2),
    fsubr("BLOCK", c::block).mv(),
    fsubr("RETURN", c::return_),
    fsubr("RETURN-FROM", c::return_from),
    fsubr("TAGBODY", c::tagbody),
    fsubr("GO", c::go),
    fsubr("LOOP", c::loop_).mv(),
    fsubr("DO", c::do_par).mv(),
    fsubr("DO*", c::do_seq).mv(),
    fsubr("DOLIST", c::dolist).mv(),
    fsubr("DOTIMES", c::dotimes).mv(),
    fsubr("CATCH", c::catch).mv(),
    fsubr("THROW", c::throw),
    fsubr("UNWIND-PROTECT", c::unwind_protect).mv(),
    subr("VALUES", c::values).mv(),
    fsubr("MULTIPLE-VALUE-CALL", c::multiple_value_call).mv(),
    fsubr("MULTIPLE-VALUE-PROG1", c::multiple_value_prog1).mv(),
    fsubr("NTH-VALUE", c::nth_value),
    fsubr("ERRSET", c::errset),
    fsubr("IN-PACKAGE", sym::in_package),
    // evaluation
    subr("EVAL", eval).mv(),
    subr("APPLY", apply).mv(),
    subr("FUNCALL", funcall).mv(),
    subr("IDENTITY", identity),
    subr("MACROEXPAND", macroexpand).mv(),
    subr("MACROEXPAND-1", macroexpand_1).mv(),
    subr("GET-LAMBDA-EXPRESSION", get_lambda_expression),
    subr("ERROR", crate::debug::error_),
    subr("GC", crate::gc::gc),
    subr("ROOM", crate::gc::room),
    subr("EXPAND", crate::gc::expand),
    subr("ALLOC", crate::gc::alloc),
    subr("TYPE-OF", type_of),
    subr("EXIT", exit),
    // symbols and packages
    subr("SET", sym::set),
    subr("SYMBOL-VALUE", sym::symbol_value),
    subr("SYMBOL-FUNCTION", sym::symbol_function),
    subr("SYMBOL-PLIST", sym::symbol_plist),
    subr("SYMBOL-NAME", sym::symbol_name),
    subr("SYMBOL-PACKAGE", sym::symbol_package),
    subr("BOUNDP", sym::boundp),
    subr("FBOUNDP", sym::fboundp),
    subr("MAKUNBOUND", sym::makunbound),
    subr("FMAKUNBOUND", sym::fmakunbound),
    subr("SPECIALP", sym::specialp),
    subr("CONSTANTP", sym::constantp),
    subr("MARK-AS-SPECIAL", sym::mark_as_special),
    subr("GENSYM", sym::gensym),
    subr("MAKE-SYMBOL", sym::make_symbol),
    subr("INTERN", sym::intern).mv(),
    subr("GET", sym::get),
    subr("PUTPROP", sym::putprop),
    subr("REMPROP", sym::remprop),
    subr("EXPORT", sym::export),
    subr("FIND-PACKAGE", sym::find_package),
    subr("PACKAGE-NAME", sym::package_name),
    subr("MAKE-PACKAGE", sym::make_package),
    subr("UNEXPORT", sym::unexport),
    subr("IMPORT", sym::import),
    subr("USE-PACKAGE", sym::use_package),
    subr("UNUSE-PACKAGE", sym::unuse_package),
    subr("PACKAGE-USE-LIST", sym::package_use_list),
    subr("PACKAGE-USED-BY-LIST", sym::package_used_by_list),
    subr("PACKAGE-SHADOWING-SYMBOLS", sym::package_shadowing_symbols),
    subr("PACKAGE-NICKNAMES", sym::package_nicknames),
    subr("PACKAGE-OBARRAY", sym::package_obarray),
    subr("PACKAGE-VALID-P", sym::package_valid_p),
    subr("LIST-ALL-PACKAGES", sym::list_all_packages),
    subr("UNINTERN", sym::unintern),
    subr("SHADOW", sym::shadow),
    subr("SHADOWING-IMPORT", sym::shadowing_import),
    subr("FIND-SYMBOL", sym::find_symbol).mv(),
    subr("DELETE-PACKAGE", sym::delete_package),
    subr("RENAME-PACKAGE", sym::rename_package),
    subr("FIND-ALL-SYMBOLS", sym::find_all_symbols),
    // hash tables
    subr("HASH", hash::hash),
    subr("GETHASH", hash::gethash).mv(),
    subr("REMHASH", hash::remhash),
    subr("MAKE-HASH-TABLE", hash::make_hash_table),
    subr("CLRHASH", hash::clrhash),
    subr("MAPHASH", hash::maphash),
    subr("HASH-TABLE-COUNT", hash::hash_table_count),
    // lists (C xllist.c)
    subr("CAR", list::car),
    subr("CDR", list::cdr),
    subr("CAAR", list::caar),
    subr("CADR", list::cadr),
    subr("CDAR", list::cdar),
    subr("CDDR", list::cddr),
    subr("CAAAR", list::caaar),
    subr("CAADR", list::caadr),
    subr("CADAR", list::cadar),
    subr("CADDR", list::caddr),
    subr("CDAAR", list::cdaar),
    subr("CDADR", list::cdadr),
    subr("CDDAR", list::cddar),
    subr("CDDDR", list::cdddr),
    subr("CAAAAR", list::caaaar),
    subr("CAAADR", list::caaadr),
    subr("CAADAR", list::caadar),
    subr("CAADDR", list::caaddr),
    subr("CADAAR", list::cadaar),
    subr("CADADR", list::cadadr),
    subr("CADDAR", list::caddar),
    subr("CADDDR", list::cadddr),
    subr("CDAAAR", list::cdaaar),
    subr("CDAADR", list::cdaadr),
    subr("CDADAR", list::cdadar),
    subr("CDADDR", list::cdaddr),
    subr("CDDAAR", list::cddaar),
    subr("CDDADR", list::cddadr),
    subr("CDDDAR", list::cdddar),
    subr("CDDDDR", list::cddddr),
    subr("CONS", list::cons),
    subr("LIST", list::list),
    subr("LIST*", list::list_star),
    subr("APPEND", list::append),
    subr("REVERSE", list::reverse),
    subr("NREVERSE", list::nreverse),
    subr("LAST", list::last),
    subr("BUTLAST", list::butlast),
    subr("NTH", list::nth),
    subr("NTHCDR", list::nthcdr),
    subr("MEMBER", list::member),
    subr("ASSOC", list::assoc),
    subr("LENGTH", list::length),
    subr("LIST-LENGTH", list::list_length),
    subr("MAPC", list::mapc),
    subr("MAPCAR", list::mapcar),
    subr("MAPL", list::mapl),
    subr("MAPLIST", list::maplist),
    subr("MAPCAN", list::mapcan),
    subr("MAPCON", list::mapcon),
    subr("RPLACA", list::rplaca),
    subr("RPLACD", list::rplacd),
    subr("NCONC", list::nconc),
    subr("ENDP", list::endp),
    subr("MAKE-ARRAY", list::make_array),
    subr("AREF", list::aref),
    subr("VECTOR", list::vector),
    // predicates
    subr("ATOM", list::atom),
    subr("SYMBOLP", list::symbolp),
    subr("NUMBERP", list::numberp),
    subr("INTEGERP", list::integerp),
    subr("FLOATP", list::floatp),
    subr("STRINGP", list::stringp),
    subr("CHARACTERP", list::characterp),
    subr("ARRAYP", list::arrayp),
    subr("STREAMP", list::streamp),
    subr("NULL", list::null),
    subr("NOT", list::null),
    subr("LISTP", list::listp),
    subr("CONSP", list::consp),
    subr("FUNCTIONP", list::functionp),
    subr("EQ", list::eq),
    subr("EQL", list::eql),
    subr("EQUAL", list::equal),
    // numbers (C xlmath.c)
    subr("+", n::add),
    subr("-", n::sub),
    subr("*", n::mul),
    subr("/", n::div),
    subr("1+", n::one_plus),
    subr("1-", n::one_minus),
    subr("REM", n::rem),
    subr("MOD", n::mod_),
    subr("MIN", n::min),
    subr("MAX", n::max),
    subr("ABS", n::abs),
    subr("GCD", n::gcd),
    subr("TRUNCATE", n::truncate).mv(),
    subr("FLOOR", n::floor).mv(),
    subr("CEILING", n::ceiling).mv(),
    subr("ROUND", n::round).mv(),
    subr("LCM", n::lcm),
    subr("RATIONAL", n::rational),
    subr("PHASE", n::phase),
    subr("RATIONALP", n::rationalp),
    subr("COMPLEXP", n::complexp),
    subr("NUMERATOR", n::numerator),
    subr("DENOMINATOR", n::denominator),
    subr("COMPLEX", n::complex),
    subr("CONJUGATE", n::conjugate),
    subr("REALPART", n::realpart),
    subr("IMAGPART", n::imagpart),
    subr("FLOAT", n::float),
    subr("SQRT", n::sqrt),
    subr("EXP", n::exp),
    subr("EXPT", n::expt),
    subr("LOG", n::log),
    subr("SIN", n::sin),
    subr("COS", n::cos),
    subr("TAN", n::tan),
    subr("ASIN", n::asin),
    subr("ACOS", n::acos),
    subr("ATAN", n::atan),
    subr("RANDOM", n::random),
    subr("LOGAND", n::logand),
    subr("LOGIOR", n::logior),
    subr("LOGXOR", n::logxor),
    subr("LOGNOT", n::lognot),
    subr("LOGEQV", n::logeqv),
    subr("LOGNAND", n::lognand),
    subr("LOGNOR", n::lognor),
    subr("LOGANDC1", n::logandc1),
    subr("LOGANDC2", n::logandc2),
    subr("LOGORC1", n::logorc1),
    subr("LOGORC2", n::logorc2),
    subr("LOGTEST", n::logtest),
    subr("LOGBITP", n::logbitp),
    subr("LOGCOUNT", n::logcount),
    subr("INTEGER-LENGTH", n::integer_length),
    subr("ASH", n::ash),
    subr("MINUSP", n::minusp),
    subr("ZEROP", n::zerop),
    subr("PLUSP", n::plusp),
    subr("EVENP", n::evenp),
    subr("ODDP", n::oddp),
    subr("=", n::num_eq),
    subr("/=", n::num_ne),
    subr("<", n::num_lt),
    subr(">", n::num_gt),
    subr("<=", n::num_le),
    subr(">=", n::num_ge),
    // strings and characters (C xlstr.c)
    subr("STRING", string::string),
    subr("CHAR", string::char),
    subr("CONCATENATE", string::concatenate),
    subr("SUBSEQ", string::subseq),
    subr("STRING=", string::str_eq),
    subr("STRING/=", string::str_ne),
    subr("STRING<", string::str_lt),
    subr("STRING>", string::str_gt),
    subr("STRING<=", string::str_le),
    subr("STRING>=", string::str_ge),
    subr("STRING-EQUAL", string::stri_eq),
    subr("STRING-NOT-EQUAL", string::stri_ne),
    subr("STRING-LESSP", string::stri_lt),
    subr("STRING-GREATERP", string::stri_gt),
    subr("STRING-NOT-GREATERP", string::stri_le),
    subr("STRING-NOT-LESSP", string::stri_ge),
    subr("STRING-UPCASE", string::string_upcase),
    subr("STRING-DOWNCASE", string::string_downcase),
    subr("NSTRING-UPCASE", string::nstring_upcase),
    subr("STRING-CAPITALIZE", string::string_capitalize),
    subr("NSTRING-CAPITALIZE", string::nstring_capitalize),
    subr("NSTRING-DOWNCASE", string::nstring_downcase),
    subr("STRING-TRIM", string::string_trim),
    subr("STRING-LEFT-TRIM", string::string_left_trim),
    subr("STRING-RIGHT-TRIM", string::string_right_trim),
    subr("CHAR-INT", string::char_int),
    subr("CHAR-CODE", string::char_code),
    subr("INT-CHAR", string::code_char),
    subr("CODE-CHAR", string::code_char),
    subr("CHAR-UPCASE", string::char_upcase),
    subr("CHAR-DOWNCASE", string::char_downcase),
    subr("UPPER-CASE-P", string::upper_case_p),
    subr("LOWER-CASE-P", string::lower_case_p),
    subr("BOTH-CASE-P", string::both_case_p),
    subr("ALPHA-CHAR-P", string::alpha_char_p),
    subr("ALPHANUMERICP", string::alphanumericp),
    subr("DIGIT-CHAR-P", string::digit_char_p),
    subr("DIGIT-CHAR", string::digit_char),
    subr("CHAR=", string::char_eq),
    subr("CHAR/=", string::char_ne),
    subr("CHAR<", string::char_lt),
    subr("CHAR>", string::char_gt),
    subr("CHAR<=", string::char_le),
    subr("CHAR>=", string::char_ge),
    subr("CHAR-EQUAL", string::chari_eq),
    subr("CHAR-NOT-EQUAL", string::chari_ne),
    subr("CHAR-LESSP", string::chari_lt),
    subr("CHAR-GREATERP", string::chari_gt),
    subr("CHAR-NOT-GREATERP", string::chari_le),
    subr("CHAR-NOT-LESSP", string::chari_ge),
    // input/output (C xlfio.c)
    subr("READ", io_::read),
    subr(
        "READ-PRESERVING-WHITESPACE",
        io_::read_preserving_whitespace,
    ),
    subr("OPEN", io_::open),
    subr("CLOSE", io_::close),
    subr("READ-BYTE", io_::read_byte),
    subr("WRITE-BYTE", io_::write_byte),
    subr("FILE-POSITION", io_::file_position),
    subr("FILE-LENGTH", io_::file_length),
    subr("OPEN-STREAM-P", io_::open_stream_p),
    subr("INPUT-STREAM-P", io_::input_stream_p),
    subr("OUTPUT-STREAM-P", io_::output_stream_p),
    subr("TRUENAME", io_::truename),
    subr("DELETE-FILE", io_::delete_file),
    subr("SYSTEM", io_::system),
    subr("GET-KEY", io_::get_key),
    subr("POPEN", io_::popen),
    subr("GOTO-XY", crate::graphics::goto_xy),
    subr("CLS", crate::graphics::cls),
    subr("CLEOL", crate::graphics::cleol),
    subr("MODE", crate::graphics::mode),
    subr("COLOR", crate::graphics::color),
    subr("BRUSH", crate::graphics::brush),
    subr("FONT", crate::graphics::font),
    subr("MOVE", crate::graphics::move_),
    subr("DRAW", crate::graphics::draw),
    subr("MOVEREL", crate::graphics::moverel),
    subr("DRAWREL", crate::graphics::drawrel),
    subr("DRAWRECT", crate::graphics::drawrect),
    subr("DRAWELLIPSE", crate::graphics::drawellipse),
    subr("PCLOSE", io_::pclose),
    subr("PRINT", io_::print),
    subr("PRIN1", io_::prin1),
    subr("PRINC", io_::princ),
    subr("TERPRI", io_::terpri),
    subr("FRESH-LINE", io_::fresh_line),
    subr("FLATSIZE", io_::flatsize),
    subr("FLATC", io_::flatc),
    subr("READ-CHAR", io_::read_char),
    subr("PEEK-CHAR", io_::peek_char),
    subr("WRITE-CHAR", io_::write_char),
    subr("READ-LINE", io_::read_line),
    subr("MAKE-STRING-INPUT-STREAM", io_::make_string_input_stream),
    subr("MAKE-STRING-OUTPUT-STREAM", io_::make_string_output_stream),
    subr("GET-OUTPUT-STREAM-STRING", io_::get_output_stream_string),
    subr("GET-OUTPUT-STREAM-LIST", io_::get_output_stream_list),
    subr("LOAD", io_::load),
    subr("FORMAT", format::format),
    subr("ELT", seq::elt),
    subr("MAP", seq::map),
    subr("MAP-INTO", seq::map_into),
    subr("EVERY", seq::every),
    subr("SOME", seq::some),
    subr("NOTANY", seq::notany),
    subr("NOTEVERY", seq::notevery),
    subr("REMOVE", seq::remove),
    subr("REMOVE-IF", seq::remove_if),
    subr("REMOVE-IF-NOT", seq::remove_if_not),
    subr("DELETE", seq::delete),
    subr("DELETE-IF", seq::delete_if),
    subr("DELETE-IF-NOT", seq::delete_if_not),
    subr("SUBSTITUTE", seq::substitute),
    subr("SUBSTITUTE-IF", seq::substitute_if),
    subr("SUBSTITUTE-IF-NOT", seq::substitute_if_not),
    subr("NSUBSTITUTE", seq::nsubstitute),
    subr("NSUBSTITUTE-IF", seq::nsubstitute_if),
    subr("NSUBSTITUTE-IF-NOT", seq::nsubstitute_if_not),
    subr("COUNT", seq::count),
    subr("COUNT-IF", seq::count_if),
    subr("COUNT-IF-NOT", seq::count_if_not),
    subr("FIND", seq::find),
    subr("FIND-IF", seq::find_if),
    subr("FIND-IF-NOT", seq::find_if_not),
    subr("POSITION", seq::position),
    subr("POSITION-IF", seq::position_if),
    subr("POSITION-IF-NOT", seq::position_if_not),
    subr("SEARCH", seq::search),
    subr("REDUCE", seq::reduce),
    subr("REMOVE-DUPLICATES", seq::remove_duplicates),
    subr("SORT", seq::sort),
    subr("STABLE-SORT", seq::sort),
    subr("ADJOIN", seq::adjoin),
    subr("UNION", seq::union),
    subr("INTERSECTION", seq::intersection),
    subr("SET-DIFFERENCE", seq::set_difference),
    subr("SUBSETP", seq::subsetp),
    subr("SUBST", seq::subst),
    subr("NSUBST", seq::nsubst),
    subr("NSUBST-IF", seq::nsubst_if),
    subr("NSUBST-IF-NOT", seq::nsubst_if_not),
    subr("SUBLIS", seq::sublis),
    subr("NSUBLIS", seq::nsublis),
    subr("COERCE", seq::coerce),
    subr("COMPLEMENT", seq::complement),
];

impl Interp {
    /// Put every named builtin in its symbol's function cell (C `xlsubr` setup).
    pub(crate) fn init_builtins(&mut self) {
        for (id, b) in TABLE.iter().enumerate() {
            if let Some(name) = b.name {
                let sym = self.enter(name);
                let f = self.heap.alloc(Obj::Subr(id as u16));
                self.set_function(sym, f);
            }
        }
        // C `xlsymbols`: type names (a_*) exist in XLISP from the start, so code
        // read later in USER finds them.
        for name in [
            "SUBR",
            "FSUBR",
            "FIXNUM",
            "FLONUM",
            "OBJECT",
            "FILE-STREAM",
            "ARRAY",
            "CLOSURE",
            "CHARACTER",
            "UNNAMED-STREAM",
            "LIST",
            "NUMBER",
            "NULL",
            "ATOM",
            "STREAM",
            "SATISFIES",
            "STRUCT",
            "COMPLEX",
            "INTEGER",
            "REAL",
            "RATIO",
            "RATIONAL",
            "BIGNUM",
            "UNSIGNED-BYTE",
            "SIGNED-BYTE",
            "PACKAGE",
            "RANDOM-STATE",
        ] {
            self.enter(name);
        }
        // C `xlinit`: synonyms share the subr.
        for (alias, name) in [
            ("FIRST", "CAR"),
            ("SECOND", "CADR"),
            ("THIRD", "CADDR"),
            ("FOURTH", "CADDDR"),
            ("REST", "CDR"),
        ] {
            let f = self.enter(name);
            let f = self.function(f);
            let sym = self.enter(alias);
            self.set_function(sym, f);
        }
    }
}

// --- argument helpers (C xlsubr.c) ---

/// Cursor over the evaluated arguments of a subr (C `xlargv`/`xlargc`).
pub struct Args<'a> {
    v: &'a [Value],
    i: usize,
}

impl<'a> Args<'a> {
    pub fn new(v: &'a [Value]) -> Self {
        Args { v, i: 0 }
    }

    /// C `xlgetarg`.
    pub fn next(&mut self) -> LResult {
        let a = *self.v.get(self.i).ok_or_else(too_few)?;
        self.i += 1;
        Ok(a)
    }

    pub fn opt(&mut self) -> Option<Value> {
        let a = self.v.get(self.i).copied();
        self.i += a.is_some() as usize;
        a
    }

    pub fn more(&self) -> bool {
        self.i < self.v.len()
    }

    /// C `xllastarg`.
    pub fn done(&self) -> LResult<()> {
        if self.more() {
            return fail("too many arguments");
        }
        Ok(())
    }

    pub fn rest(&mut self) -> &'a [Value] {
        let r = &self.v[self.i..];
        self.i = self.v.len();
        r
    }

    /// C `xlgetkeyarg` for each name, then `xllastkey`: returns the value of each
    /// keyword (first occurrence). Other keywords are an error unless
    /// `:ALLOW-OTHER-KEYS` is given a true value.
    pub fn keys<const N: usize>(
        &mut self,
        it: &mut Interp,
        names: [&str; N],
    ) -> LResult<[Option<Value>; N]> {
        let rest = self.rest();
        if rest.len() % 2 == 1 {
            return fail("keyword value missing");
        }
        let keys = names.map(|n| it.enter(n));
        let mut vals = [None; N];
        let mut unknown = false;
        for kv in rest.chunks(2) {
            match keys.iter().position(|&k| k == kv[0]) {
                Some(i) => {
                    vals[i].get_or_insert(kv[1]);
                }
                None => unknown = true,
            }
        }
        let aok = it.s.k_allow_other_keys;
        if unknown && !rest.chunks(2).any(|kv| kv[0] == aok && !kv[1].is_nil()) {
            return fail("too many arguments");
        }
        Ok(vals)
    }
}

pub fn too_few() -> Unwind {
    Unwind::Error {
        msg: "too few arguments".into(),
        arg: None,
    }
}

/// Exactly `n` arguments.
pub fn nargs(args: &[Value], n: usize) -> LResult<()> {
    match args.len().cmp(&n) {
        std::cmp::Ordering::Less => Err(too_few()),
        std::cmp::Ordering::Greater => fail("too many arguments"),
        std::cmp::Ordering::Equal => Ok(()),
    }
}

pub fn one(args: &[Value]) -> LResult {
    nargs(args, 1)?;
    Ok(args[0])
}

pub fn two(args: &[Value]) -> LResult<(Value, Value)> {
    nargs(args, 2)?;
    Ok((args[0], args[1]))
}

pub fn bad<T>(v: Value) -> LResult<T> {
    error("bad argument type", v)
}

pub fn bool_val(it: &Interp, b: bool) -> Value {
    if b { it.s.t } else { Value::Nil }
}

pub fn list_arg(it: &Interp, v: Value) -> LResult {
    if it.is_list(v) { Ok(v) } else { bad(v) }
}

pub fn symbol_arg(it: &Interp, v: Value) -> LResult {
    if it.is_symbol(v) { Ok(v) } else { bad(v) }
}

pub fn fixnum_arg(v: Value) -> LResult<i64> {
    match v {
        Value::Fixnum(n) => Ok(n),
        _ => bad(v),
    }
}

pub fn char_arg(v: Value) -> LResult<u8> {
    match v {
        Value::Char(c) => Ok(c),
        _ => bad(v),
    }
}

/// The bytes of a string argument.
pub fn string_arg(it: &Interp, v: Value) -> LResult<Vec<u8>> {
    match it.heap.get(v) {
        Some(Obj::Str(s)) => Ok(s.clone()),
        _ => bad(v),
    }
}

// --- evaluation ---

/// C `xeval`: evaluate in the global environment.
fn eval(it: &mut Interp, args: &[Value]) -> LResult {
    let form = one(args)?;
    it.scoped(|it| {
        it.env = Value::Nil;
        it.fenv = Value::Nil;
        it.eval(form)
    })
}

fn apply(it: &mut Interp, args: &[Value]) -> LResult {
    if args.len() < 2 {
        return Err(too_few());
    }
    let lst = args[args.len() - 1];
    if !it.is_list(lst) {
        return error("last argument must be a list", lst);
    }
    let mut argv = args[1..args.len() - 1].to_vec();
    argv.extend(it.list_items(lst));
    it.apply(args[0], &argv)
}

fn funcall(it: &mut Interp, args: &[Value]) -> LResult {
    let Some((&f, rest)) = args.split_first() else {
        return Err(too_few());
    };
    it.apply(f, rest)
}

fn identity(_: &mut Interp, args: &[Value]) -> LResult {
    one(args)
}

fn macroexpand(it: &mut Interp, args: &[Value]) -> LResult {
    let form = one(args)?;
    let val = it.macroexpand(form)?;
    let expanded = bool_val(it, val != form);
    Ok(it.set_values(vec![val, expanded]))
}

fn macroexpand_1(it: &mut Interp, args: &[Value]) -> LResult {
    let form = one(args)?;
    let val = it.macroexpand_1(form)?;
    let expanded = bool_val(it, val.is_some());
    Ok(it.set_values(vec![val.unwrap_or(form), expanded]))
}

/// C `xgetlambda`: `(LAMBDA args . body)` or `(MACRO args . body)`; NIL for non-closures.
fn get_lambda_expression(it: &mut Interp, args: &[Value]) -> LResult {
    let f = one(args)?;
    let Some(Obj::Closure(c)) = it.heap.get(f) else {
        return Ok(Value::Nil);
    };
    let (is_macro, lambda, body) = (c.is_macro, c.lambda, c.body);
    let kind = if is_macro {
        it.enter("MACRO")
    } else {
        it.s.lambda
    };
    let rest = it.cons(lambda, body);
    Ok(it.cons(kind, rest))
}

/// C `xerror`: `(error "message" [arg])`.
/// C `xtype`.
fn type_of(it: &mut Interp, args: &[Value]) -> LResult {
    let v = one(args)?;
    Ok(type_symbol(it, v))
}

/// The TYPE-OF of a value (NIL for unbound or free).
fn type_symbol(it: &mut Interp, v: Value) -> Value {
    let name = match v {
        Value::Nil => "LIST",
        Value::Unbound => return Value::Nil,
        Value::Fixnum(_) => "FIXNUM",
        Value::Flonum(_) => "FLONUM",
        Value::Char(_) => "CHARACTER",
        Value::Obj(_) => match it.heap.get(v).unwrap() {
            Obj::Cons(..) => "CONS",
            Obj::Symbol(_) => "SYMBOL",
            Obj::Str(_) => "STRING",
            Obj::Vector(_) => "ARRAY",
            Obj::Package(_) => "PACKAGE",
            Obj::Closure(_) => "CLOSURE",
            Obj::Subr(id) => match TABLE[*id as usize].kind {
                Kind::Subr(_) => "SUBR",
                Kind::FSubr(_) => "FSUBR",
            },
            Obj::Stream(io_::Stream::Unnamed(_)) => "UNNAMED-STREAM",
            Obj::Stream(_) => "FILE-STREAM",
            Obj::Bignum(_) => "BIGNUM",
            Obj::Ratio(_) => "RATIO",
            Obj::Complex(..) => "COMPLEX",
            Obj::Struct(items) => return items[0],
            Obj::Object(_) => "OBJECT",
            Obj::Free => return Value::Nil,
        },
    };
    it.enter(name)
}

fn internal_run_time(_: &mut Interp, args: &[Value]) -> LResult {
    nargs(args, 0)?;
    Ok(Value::Fixnum(crate::os::run_ticks()))
}

fn internal_real_time(_: &mut Interp, args: &[Value]) -> LResult {
    nargs(args, 0)?;
    Ok(Value::Fixnum(crate::os::real_ticks()))
}

/// C `xgeneric`: a cons copy, a vector of an object's cells, or a string copy.
fn generic(it: &mut Interp, args: &[Value]) -> LResult {
    let v = one(args)?;
    let copy = match it.heap.get(v) {
        None => return Ok(v), // fixnums, flonums, characters
        Some(Obj::Cons(a, d)) => Obj::Cons(*a, *d),
        Some(Obj::Str(s)) => Obj::Str(s.clone()),
        Some(Obj::Vector(items) | Obj::Object(items) | Obj::Struct(items)) => {
            Obj::Vector(items.clone())
        }
        Some(Obj::Complex(r, i)) => Obj::Vector(vec![*r, *i]),
        Some(Obj::Symbol(s)) => Obj::Vector(vec![s.value, s.function, s.plist, s.package]),
        Some(Obj::Ratio(_)) => return Ok(v),
        // ponytail: C also exposes closure, package and bignum internals.
        _ => return bad(v),
    };
    Ok(it.heap.alloc(copy))
}

/// `(typep value type)`.
fn typep(it: &mut Interp, args: &[Value]) -> LResult {
    let (v, ty) = two(args)?;
    let r = xltypep(it, v, ty)?;
    Ok(bool_val(it, r))
}

/// C `xltypep`. `v` and `ty` are rooted by the caller (SATISFIES evaluates).
fn xltypep(it: &mut Interp, v: Value, ty: Value) -> LResult<bool> {
    if it.is_symbol(ty) || ty.is_nil() {
        let is = |it: &mut Interp, name: &str| ty == it.enter(name);
        if ty == it.s.t {
            return Ok(true);
        }
        if is(it, "NULL") {
            return Ok(v.is_nil());
        }
        if is(it, "ATOM") {
            return Ok(!it.is_cons(v));
        }
        if is(it, "STREAM") {
            return Ok(matches!(it.heap.get(v), Some(Obj::Stream(_))));
        }
        if is(it, "FUNCTION") {
            let f = matches!(it.heap.get(v), Some(Obj::Subr(_) | Obj::Closure(_)))
                || it.is_symbol(v)
                || (it.is_cons(v) && it.car(v) == it.s.lambda);
            return Ok(f);
        }
        if v.is_nil() {
            return Ok(is(it, "LIST") || is(it, "SYMBOL"));
        }
        if let Some(Obj::Struct(items)) = it.heap.get(v) {
            let first = items[0];
            return Ok((is(it, "STRUCT") && first != it.s.hash_table) || first == ty);
        }
        let n = it.num(v);
        if is(it, "NUMBER") {
            return Ok(n.is_some());
        }
        if is(it, "INTEGER") {
            return Ok(matches!(n, Some(Num::Fix(_) | Num::Big(_))));
        }
        if is(it, "REAL") {
            return Ok(n.is_some_and(|n| !matches!(n, Num::Cpx(_))));
        }
        if is(it, "RATIONAL") {
            return Ok(matches!(n, Some(Num::Fix(_) | Num::Big(_) | Num::Rat(_))));
        }
        // C `xlcvttype`: the TYPE-OF name, with LIST a synonym of CONS.
        let actual = type_symbol(it, v);
        return Ok(actual == ty || (is(it, "LIST") && it.is_cons(v)));
    }
    if it.is_cons(ty) {
        let (f, rest) = (it.car(ty), it.cdr(ty));
        let one_arg = it.is_cons(rest) && !it.is_cons(it.cdr(rest));
        let named = |it: &mut Interp, name: &str| f == it.enter(name);
        if named(it, "NOT") && one_arg {
            return Ok(!xltypep(it, v, it.car(rest))?);
        }
        if named(it, "SATISFIES") && one_arg {
            let r = it.apply(it.car(rest), &[v])?;
            return Ok(!r.is_nil());
        }
        if named(it, "OBJECT") && one_arg {
            let c = it.car(rest);
            let c = if it.is_symbol(c) { it.value(c) } else { c };
            return Ok(it.is_object(v) && it.class_of(v) == c);
        }
        if named(it, "AND") || named(it, "OR") {
            let and = named(it, "AND");
            for t in it.list_items(rest) {
                if xltypep(it, v, t)? != and {
                    return Ok(!and);
                }
            }
            return Ok(and);
        }
        if named(it, "MEMBER") {
            return Ok(it.list_items(rest).into_iter().any(|x| it.eql(x, v)));
        }
    }
    error("bad type specifier", ty)
}

/// C `xexit`.
fn exit(_: &mut Interp, args: &[Value]) -> LResult {
    nargs(args, 0)?;
    use std::io::Write;
    let _ = std::io::stdout().flush();
    std::process::exit(0);
}
