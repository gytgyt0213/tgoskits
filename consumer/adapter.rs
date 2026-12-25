//! Compile against the public API only. Entry is simulated with captured
//! ax-cpu exit values. No virtualization instructions or host pinning here.
#![no_std]
#![forbid(unsafe_code)]

use ax_cpu::virtualization::{SvmExitCode, SvmExitInfo, VmxExitInfo, VmxExitReason};
use axaddrspace::{EptPageTableMetadata, NptPageTableMetadata};
use axvm_execution::{
    Backend, CpuSet, HostOps, RetirementFailure, RunError, RunSession, VcpuRunResult, VmExit,
};

struct Captured<R> {
    record: Option<R>,
    cpu: usize,
    loaded: bool,
}

impl<R> Backend for Captured<R> {
    type Error = &'static str;

    fn load(&mut self) -> Result<(), Self::Error> {
        assert!(!self.loaded);
        self.loaded = true;
        Ok(())
    }

    fn unload(&mut self) -> Result<(), Self::Error> {
        assert!(self.loaded);
        self.loaded = false;
        Ok(())
    }

    fn retirement_failed(&mut self, _: RetirementFailure<Self::Error>) -> ! {
        panic!("retirement failed")
    }
}

impl<R> HostOps for Captured<R> {
    fn with_pin<T>(&mut self, operation: impl FnOnce(&mut Self, usize) -> T) -> T {
        let value = operation(self, self.cpu);
        assert!(!self.loaded);
        value
    }
}

type Outcome<R> = Result<VcpuRunResult<VmExit<R>>, RunError<&'static str>>;

fn step<R>(
    session: &mut RunSession<'_, u32>,
    cpus: &CpuSet,
    cpu: usize,
    record: R,
    decode: impl FnOnce(R) -> VmExit<R>,
) -> Outcome<R> {
    let mut host = Captured {
        record: Some(record),
        cpu,
        loaded: false,
    };
    session
        .run_once(cpus, Some(cpu), &mut host, |host, loaded| {
            assert!(host.loaded);
            if let Some(value) = loaded.take_completion() {
                assert_eq!(value, 0x5a);
            }
            loaded.enter(
                || false,
                || false,
                |_| host.record.take().map(decode).ok_or("missing exit"),
            )
        })?
        .map_err(RunError::Backend)
}

pub fn svm(
    session: &mut RunSession<'_, u32>,
    cpus: &CpuSet,
    cpu: usize,
    exit: SvmExitInfo,
) -> Outcome<SvmExitInfo> {
    let _ = core::mem::size_of::<NptPageTableMetadata>();
    step(session, cpus, cpu, exit, |x| {
        if matches!(x.exit_code, Ok(SvmExitCode::Hlt)) {
            VmExit::Halt
        } else {
            VmExit::Arch(x)
        }
    })
}

pub fn vmx(
    session: &mut RunSession<'_, u32>,
    cpus: &CpuSet,
    cpu: usize,
    exit: VmxExitInfo,
) -> Outcome<VmxExitInfo> {
    let _ = core::mem::size_of::<EptPageTableMetadata>();
    step(session, cpus, cpu, exit, |x| {
        if !x.entry_failure && matches!(x.exit_reason, Ok(VmxExitReason::Hlt)) {
            VmExit::Halt
        } else {
            VmExit::Arch(x)
        }
    })
}

#[cfg(test)]
mod tests {
    use axvm_execution::{Vcpu, Vm};

    use super::*;

    #[test]
    fn svm_hlt_and_unknown_exit() {
        let (vm, vcpu, cpus) = (Vm::new(), Vcpu::new(), CpuSet::new());
        cpus.mark_enabled(1);
        let mut session = vm.begin_run(&vcpu).unwrap();
        vm.open();
        session.defer(0x5a).unwrap();
        let exit = SvmExitInfo {
            exit_code: Ok(SvmExitCode::Hlt),
            exit_info_1: 0,
            exit_info_2: 0,
            guest_rip: 0x2000,
            guest_next_rip: 0x2001,
        };
        assert!(matches!(
            svm(&mut session, &cpus, 1, exit),
            Ok(VcpuRunResult::VmExit(VmExit::Halt))
        ));
        let unknown = SvmExitInfo {
            exit_code: Err(0xbad),
            ..exit
        };
        assert!(matches!(svm(&mut session, &cpus, 1, unknown),
            Ok(VcpuRunResult::VmExit(VmExit::Arch(x))) if x.exit_code == Err(0xbad)));
        assert!(!vcpu.bound());
    }

    #[test]
    fn vmx_hlt_and_failed_entry() {
        let (vm, vcpu, cpus) = (Vm::new(), Vcpu::new(), CpuSet::new());
        cpus.mark_enabled(2);
        let mut session = vm.begin_run(&vcpu).unwrap();
        vm.open();
        session.defer(0x5a).unwrap();
        let exit = |entry_failure| VmxExitInfo {
            entry_failure,
            exit_reason: Ok(VmxExitReason::Hlt),
            exit_instruction_length: 1,
            guest_rip: 0x2000,
        };
        assert!(matches!(
            vmx(&mut session, &cpus, 2, exit(false)),
            Ok(VcpuRunResult::VmExit(VmExit::Halt))
        ));
        assert!(matches!(vmx(&mut session, &cpus, 2, exit(true)),
            Ok(VcpuRunResult::VmExit(VmExit::Arch(x))) if x.entry_failure));
        assert!(!vcpu.bound());
    }
}

#[cfg(test)]
mod contention {
    extern crate std;
    use axvm_execution::{Vcpu, Vm};

    use self::std::{sync::mpsc::sync_channel, thread, time::Duration};
    use super::*;

    #[test]
    fn other_thread_cannot_take_running_vcpu_or_its_cpu() {
        let (vm, first, sibling) = (Vm::new(), Vcpu::new(), Vcpu::new());
        let cpus = CpuSet::new();
        for cpu in [0, 1] {
            assert!(cpus.mark_enabled(cpu));
        }
        let (loaded, entered) = sync_channel(0);
        let (done, release) = sync_channel(0);
        let timeout = Duration::from_secs(10);
        // Test-only rendezvous in a fake load. Never block a real pinned CPU.
        thread::scope(|scope| {
            scope.spawn(|| {
                let release = release;
                let mut run = vm.begin_run::<()>(&first).unwrap();
                let mut host = Captured {
                    record: Some(()),
                    cpu: 0,
                    loaded: false,
                };
                run.run_once(&cpus, None, &mut host, |_, _| {
                    loaded.send(()).unwrap();
                    release.recv_timeout(timeout).unwrap();
                })
                .unwrap();
            });
            entered.recv_timeout(timeout).unwrap();
            assert!(first.bound());
            assert!(vm.begin_run::<()>(&first).is_none());
            let mut other = vm.begin_run::<()>(&sibling).unwrap();
            let mut host = Captured {
                record: Some(()),
                cpu: 0,
                loaded: false,
            };
            assert_eq!(
                other.run_once(&cpus, None, &mut host, |_, _| ()),
                Err(RunError::CpuUnavailable(0))
            );
            host.cpu = 1;
            other.run_once(&cpus, None, &mut host, |_, _| ()).unwrap();
            done.send(()).unwrap();
        });
        assert!(!first.bound());
        let mut migrated = vm.begin_run::<()>(&first).unwrap();
        let mut host = Captured {
            record: Some(()),
            cpu: 1,
            loaded: false,
        };
        migrated
            .run_once(&cpus, Some(1), &mut host, |_, _| ())
            .unwrap();
    }

    #[test]
    fn two_threads_racing_for_a_runner_get_exactly_one_winner() {
        use self::std::sync::{
            Barrier,
            atomic::{AtomicUsize, Ordering},
        };
        let (vm, vcpu) = (Vm::new(), Vcpu::new());
        let rendezvous = Barrier::new(2);
        let wins = AtomicUsize::new(0);
        thread::scope(|scope| {
            for _ in 0..2 {
                scope.spawn(|| {
                    for _ in 0..1024 {
                        rendezvous.wait();
                        let runner = vm.begin_run::<()>(&vcpu);
                        if runner.is_some() {
                            wins.fetch_add(1, Ordering::Relaxed);
                        }
                        rendezvous.wait();
                        drop(runner);
                    }
                });
            }
        });
        assert_eq!(wins.into_inner(), 1024);
    }
}
