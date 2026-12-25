//! Compile-only integration at the privileged host boundary, using the
//! conservative upstream ax-cpu API. No device or userspace emulation here.
#![no_std]
#![deny(unsafe_op_in_unsafe_fn)]

use ax_cpu::virtualization::{
    Backend as Architecture, ControlMemory, Exit, RunError as MachineError, SvmExitCode,
    SvmExitInfo, Vcpu, VirtualizationError,
};
use axvm_execution::{
    Backend, CpuSet, HostOps, RetirementFailure, RunError, RunSession, VcpuRunResult, VmExit,
};

#[derive(Debug)]
pub enum Failure {
    WrongBackend,
    Bind(VirtualizationError),
    Entry(MachineError),
    Unbind(VirtualizationError),
}

struct Pinned<'a, M: ControlMemory> {
    cpu: usize,
    machine: &'a mut Vcpu<M>,
    stop: fn(RetirementFailure<Failure>) -> !,
}

impl<M: ControlMemory> HostOps for Pinned<'_, M> {
    fn with_pin<T>(&mut self, operation: impl FnOnce(&mut Self, usize) -> T) -> T {
        // Only enter_svm can create this private adapter. Its caller already
        // holds the outer pin and IRQ mask for the whole call.
        operation(self, self.cpu)
    }
}

impl<M: ControlMemory> Backend for Pinned<'_, M> {
    type Error = Failure;

    fn load(&mut self) -> Result<(), Failure> {
        if self.machine.backend() != Architecture::Svm {
            return Err(Failure::WrongBackend);
        }
        // SAFETY: enter_svm requires exclusive ownership of an enabled CPU,
        // stable host descriptors and masked IRQs through retirement.
        unsafe { self.machine.bind() }.map_err(Failure::Bind)
    }

    fn unload(&mut self) -> Result<(), Failure> {
        // SAFETY: the same outer pin and IRQ guard remain active, and the
        // shared guard only unloads a loaded, stopped machine.
        unsafe { self.machine.unbind() }.map_err(Failure::Unbind)
    }

    fn retirement_failed(&mut self, failure: RetirementFailure<Failure>) -> ! {
        (self.stop)(failure)
    }
}

/// Check one fully prepared, non-I/O entry against upstream ax-cpu. No user
/// bytes, pending read effects or asynchronous signal queues in this example.
///
/// # Safety
/// The caller holds the exclusive session for this inactive SVM machine and
/// pins this enabled CPU with interrupts masked through successful retirement.
/// It satisfies ax-cpu's bind/run/unbind contracts, including stable GDT/TSS,
/// valid CPU/FPU state, GIF, intercepts and isolated, live mappings with
/// required translation invalidations. No unwinding across the pinned scope.
/// On retirement failure stop must halt without unwinding or releasing storage.
pub unsafe fn enter_svm<M: ControlMemory>(
    session: &mut RunSession<'_, ()>,
    cpus: &CpuSet,
    cpu: usize,
    machine: &mut Vcpu<M>,
    stop: fn(RetirementFailure<Failure>) -> !,
) -> Result<VcpuRunResult<VmExit<SvmExitInfo>>, RunError<Failure>> {
    let mut host = Pinned { cpu, machine, stop };
    session
        .run_once(cpus, Some(cpu), &mut host, |loaded_host, loaded| {
            loaded.enter(
                || false,
                || false,
                |_| {
                    // SAFETY: load has succeeded and enter_svm's host contract holds
                    // until the backend unloads on this CPU, including on entry error.
                    let record = unsafe { loaded_host.machine.run() }.map_err(Failure::Entry)?;
                    let Exit::Svm(exit) = record else {
                        return Err(Failure::WrongBackend);
                    };
                    Ok(match exit.exit_code {
                        Ok(SvmExitCode::Hlt) => VmExit::Halt,
                        Ok(SvmExitCode::Shutdown) => VmExit::Shutdown,
                        _ => VmExit::Arch(exit),
                    })
                },
            )
        })?
        .map_err(RunError::Backend)
}
