//! The few functions that every program needs besides its own.

use llvm_sys::LLVMOpcode;

use crate::llvm::{AttributePlace, Function, Session};

/// The exit code of a program that panics.
const PANIC_EXIT_CODE: i128 = 101;
/// The number of the standard error stream in C.
const STDERR: i128 = 2;

/// Declares `crust_rt.panic(text, length)`, which prints a message and ends the program.
pub fn declare_panic(session: &Session) -> Function {
    let params = [session.pointer_type(), session.int_type(64)];
    let panic = session.new_function("crust_rt.panic", &params, session.void_type());
    session.make_internal(panic);
    // Moves the code that calls it out of the way of the code that runs normally.
    for attribute in ["cold", "noreturn", "noinline"] {
        session.add_attribute(panic, AttributePlace::Function, attribute, 0);
    }
    panic
}

/// Writes the body of `crust_rt.panic`. It uses the C library, whose `exit` also prints what is still buffered.
pub fn define_panic(session: &Session, panic: Function) {
    let (int, pointer, void) = (session.int_type(32), session.pointer_type(), session.void_type());
    let write = session.c_function("_write", &[int, pointer, int], int);
    let exit = session.c_function("exit", &[int], void);

    session.continue_in(session.block(panic, "start"));
    let length = session.cast(LLVMOpcode::LLVMTrunc, session.param(panic, 1), int);
    session.call(write, &[session.int(int, STDERR, true), session.param(panic, 0), length]);
    session.call(exit, &[session.int(int, PANIC_EXIT_CODE, true)]);
    session.unreachable();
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
