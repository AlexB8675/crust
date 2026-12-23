//! The few functions that every program needs besides its own.
//!
//! They use the C library. What differs between systems is only in this file.

use llvm_sys::{LLVMIntPredicate, LLVMOpcode};

use crate::llvm::{AttributePlace, Function, Session, Type, Value};

/// The exit code of a program that panics.
const PANIC_EXIT_CODE: i128 = 101;
/// The number of the standard error stream in C.
const STDERR: i128 = 2;
/// Enough bytes for any 64-bit number, and the zero byte after it.
const LONGEST_NUMBER: u64 = 24;

/// A function that generated code can call.
#[derive(Clone, Copy)]
pub enum RuntimeFunction {
    /// `crust_rt.panic(text, length)` prints a message and ends the program.
    Panic,
    /// `crust_rt.panic_numbers(text, length, number, length, number, length)` does the same for a message with two
    /// numbers in it. The text consists of the three parts around them, one after the other.
    PanicNumbers,
    /// `crust_rt.text_equal(text, length, text, length)` returns whether two texts have the same bytes.
    TextEqual,
    /// `crust_rt.is_char_start(text, length, at)` returns whether a character starts at this byte, or the text ends
    /// there.
    IsCharStart,
}

use RuntimeFunction::*;

/// The functions of the runtime that a program needs. Each one is declared when something first calls it.
#[derive(Default)]
pub struct Runtime {
    declared: [Option<Function>; 4],
}

impl Runtime {
    pub fn get(&mut self, session: &Session, function: RuntimeFunction) -> Function {
        *self.declared[function as usize].get_or_insert_with(|| declare(session, function))
    }

    /// Writes the bodies of those that are needed.
    pub fn define(&self, session: &Session) {
        for (which, function) in [Panic, PanicNumbers, TextEqual, IsCharStart].into_iter().zip(self.declared)
        {
            let Some(function) = function else { continue };
            session.continue_in(session.block(function, "start"));
            match which {
                Panic => define_panic(session, function),
                PanicNumbers => define_panic_numbers(session, function),
                TextEqual => define_text_equal(session, function),
                IsCharStart => define_is_char_start(session, function),
            }
        }
    }
}

fn declare(session: &Session, function: RuntimeFunction) -> Function {
    let (text, number) = (session.pointer_type(), session.int_type(64));
    let (nothing, yes_or_no) = (session.void_type(), session.int_type(1));
    let (name, params, ret): (_, &[Type], _) = match function {
        Panic => ("crust_rt.panic", &[text, number], nothing),
        PanicNumbers => ("crust_rt.panic_numbers", &[text, number, number, number, number, number], nothing),
        TextEqual => ("crust_rt.text_equal", &[text, number, text, number], yes_or_no),
        IsCharStart => ("crust_rt.is_char_start", &[text, number, number], yes_or_no),
    };
    let declared = session.new_function(name, params, ret);
    session.make_internal(declared);
    if let Panic | PanicNumbers = function {
        // Moves the code that calls it out of the way of the code that runs normally.
        for attribute in ["cold", "noreturn", "noinline"] {
            session.add_attribute(declared, AttributePlace::Function, attribute, 0);
        }
    }
    declared
}

fn define_panic(session: &Session, panic: Function) {
    print(session, session.param(panic, 0), session.param(panic, 1));
    end_program(session);
}

fn define_panic_numbers(session: &Session, panic: Function) {
    let buffer = session.allocate(session.bytes_type(LONGEST_NUMBER), 1);
    let mut text = session.param(panic, 0);
    let [first_length, first, second_length, second, third_length] =
        [1, 2, 3, 4, 5].map(|index| session.param(panic, index));
    for (length, number) in [(first_length, first), (second_length, second)] {
        print(session, text, length);
        print_number(session, number, buffer);
        text = session.offset(text, 1, length, true);
    }
    print(session, text, third_length);
    end_program(session);
}

/// Writes text to the error stream.
fn print(session: &Session, text: Value, length: Value) {
    let (int, pointer) = (session.int_type(32), session.pointer_type());
    let write = session.c_function("_write", &[int, pointer, int], int);
    let length = session.cast(LLVMOpcode::LLVMTrunc, length, int);
    session.call(write, &[session.int(int, STDERR, true), text, length]);
}

/// Writes a number without a sign to the error stream. The buffer has space for its digits.
fn print_number(session: &Session, number: Value, buffer: Value) {
    let (int, long, pointer) = (session.int_type(32), session.int_type(64), session.pointer_type());
    let to_text = session.c_function("_ui64toa", &[long, pointer, int], pointer);
    let length_of = session.c_function("strlen", &[pointer], long);
    session.call(to_text, &[number, buffer, session.int(int, 10, true)]);
    print(session, buffer, session.call(length_of, &[buffer]));
}

/// Ends the program after a panic. C's `exit` also prints what is still buffered.
fn end_program(session: &Session) {
    let int = session.int_type(32);
    let exit = session.c_function("exit", &[int], session.void_type());
    session.call(exit, &[session.int(int, PANIC_EXIT_CODE, true)]);
    session.unreachable();
}

fn define_text_equal(session: &Session, function: Function) {
    let [first, first_length, second, second_length] =
        [0, 1, 2, 3].map(|index| session.param(function, index));
    let (int, long, pointer) = (session.int_type(32), session.int_type(64), session.pointer_type());
    let (compare, differ) = (session.block(function, "compare"), session.block(function, "differ"));
    let same_length = session.compare_ints(LLVMIntPredicate::LLVMIntEQ, first_length, second_length);
    session.branch(same_length, compare, differ);

    session.continue_in(compare);
    let memcmp = session.c_function("memcmp", &[pointer, pointer, long], int);
    let order = session.call(memcmp, &[first, second, first_length]);
    let zero = session.int(int, 0, true);
    session.return_value(session.compare_ints(LLVMIntPredicate::LLVMIntEQ, order, zero));

    session.continue_in(differ);
    session.return_value(session.int(session.int_type(1), 0, false));
}

fn define_is_char_start(session: &Session, function: Function) {
    let [text, length, at] = [0, 1, 2].map(|index| session.param(function, index));
    let (look, end) = (session.block(function, "look"), session.block(function, "end"));
    session.branch(session.compare_ints(LLVMIntPredicate::LLVMIntEQ, at, length), end, look);

    // In UTF-8, exactly the bytes after the first one of a character start with the bits `10`.
    session.continue_in(look);
    let byte_type = session.int_type(8);
    let constant = |value| session.int(byte_type, value, false);
    let byte = session.load(byte_type, session.offset(text, 1, at, true));
    let start = session.binary(LLVMOpcode::LLVMAnd, byte, constant(0b1100_0000));
    session.return_value(session.compare_ints(LLVMIntPredicate::LLVMIntNE, start, constant(0b1000_0000)));

    session.continue_in(end);
    session.return_value(session.int(session.int_type(1), 1, false));
}

/// Writes the C function `main`, where the program starts. It calls Crust's `main` and returns the exit code.
pub fn define_main(session: &Session, crust_main: Function, returns_value: bool) {
    let int = session.int_type(32);
    let main = session.new_function("main", &[], int);
    session.add_common_attributes(main);
    session.continue_in(session.block(main, "start"));
    let code = session.call(crust_main, &[]);
    session.return_value(if returns_value { code } else { session.int(int, 0, true) });
}
