use crate::Kernel;
use crate::accounting::Meter;
use crate::compiler::{CompileLimits, CompiledProgram};
use crate::engine::EngineRoots;
use crate::error::ErrorKind;
use crate::module::{ModuleEnvironment, ModuleLoadState, ModuleMetadata};
use crate::value::Value;
use crate::vm::RegisterVm;

fn metadata(name: &str) -> ModuleMetadata {
    ModuleMetadata::new(format!("/{name}.sericite"), name.to_owned(), String::new())
}

fn compile(kernel: &mut Kernel, source: &str, metadata: ModuleMetadata) -> CompiledProgram {
    let root = kernel.root();
    kernel
        .compile_root_with_metadata(root, source, metadata, CompileLimits::default())
        .unwrap()
}

fn prepare_environment(program: &CompiledProgram, meter: &mut Meter<'_>) -> ModuleEnvironment {
    let mut environment = ModuleEnvironment::prepare_exec(None, program, meter).unwrap();
    let value = program.code.constants[0];
    for name in &program.code.variables {
        assert!(environment.set_named_binding(name, value, meter).unwrap());
    }
    environment
}

fn hex(value: Value, meter: &Meter<'_>) -> String {
    meter.bigint(value.as_bigint().unwrap()).unwrap().to_hex()
}

#[test]
fn module_registry_separates_globals_without_copying_session_resources() {
    let mut kernel = Kernel::default();
    let main = compile(&mut kernel, "value = 1\n", ModuleMetadata::default());
    let main_id = main.identity();
    let imported = compile(&mut kernel, "value = 2\n", metadata("util"));
    let imported_id = imported.identity();
    let historical = compile(&mut kernel, "value = 99\n", ModuleMetadata::default());
    let historical_id = historical.identity();
    let root = kernel.root();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let mut vm = RegisterVm::new(&main, &mut meter).unwrap();
    vm.run(&main, &mut meter).unwrap();
    let home = vm.home_handle().unwrap();
    let imported_program = meter.insert_program(imported);
    let imported_program_data = meter.take_program(imported_program).unwrap();
    let environment = prepare_environment(&imported_program_data, &mut meter);
    meter.restore_program(imported_program_data);
    let module = meter
        .allocate_module(
            metadata("util"),
            imported_id,
            Some(imported_program),
            None,
            ModuleLoadState::Loaded,
        )
        .unwrap();
    *module.state.borrow_mut().environment_mut() = environment;
    meter.register_module(home, module.clone()).unwrap();

    let home_state = meter.heap.home(home).unwrap().state();
    let main_environment = prepare_environment(&main, &mut meter);
    let mut previous_environment =
        std::mem::replace(&mut home_state.borrow_mut().module, main_environment);
    previous_environment.release_unused(&mut meter);
    assert_eq!(
        hex(
            RegisterVm::named_global_binding(&home_state, main_id, "value", &mut meter)
                .unwrap()
                .unwrap(),
            &meter,
        ),
        "1"
    );
    assert_eq!(
        hex(
            RegisterVm::named_global_binding(&home_state, imported_id, "value", &mut meter)
                .unwrap()
                .unwrap(),
            &meter,
        ),
        "2"
    );
    assert_eq!(
        hex(
            RegisterVm::named_global_binding(&home_state, historical_id, "value", &mut meter)
                .unwrap()
                .unwrap(),
            &meter,
        ),
        "1"
    );
    assert_eq!(module.state.borrow().metadata().full_name(), Some("util"));
    assert_eq!(
        module.state.borrow().metadata().logical_path(),
        "/util.sericite"
    );
    assert_eq!(module.state.borrow().state(), ModuleLoadState::Loaded);
    assert_eq!(module.handle, meter.module(module.handle).unwrap().handle);
    assert!(
        matches!(Value::Module(module.handle).as_module(), Some(handle) if handle == module.handle)
    );
    assert!(home_state.borrow().workspace.is_some());
    assert_eq!(meter.heap.home(home).unwrap().module_root(), "/");

    let duplicate = meter
        .allocate_module(
            metadata("util"),
            historical_id,
            None,
            None,
            ModuleLoadState::Loading,
        )
        .unwrap();
    let error = meter.register_module(home, duplicate.clone()).unwrap_err();
    assert_eq!(error.kind, ErrorKind::InternalError);
    meter.release(duplicate.handle).unwrap();

    vm.dispose(&mut meter).unwrap();
    main.dispose(&mut meter).unwrap();
    historical.dispose(&mut meter).unwrap();
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
}

#[test]
fn loading_and_loaded_modules_survive_roots_and_dispose_incrementally() {
    let mut kernel = Kernel::default();
    let main = compile(&mut kernel, "value = 1\n", ModuleMetadata::default());
    let parent = compile(&mut kernel, "value = 2\n", metadata("pkg"));
    let child = compile(&mut kernel, "value = 3\n", metadata("pkg.util"));
    let parent_id = parent.identity();
    let child_id = child.identity();
    let root = kernel.root();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let vm = RegisterVm::new(&main, &mut meter).unwrap();
    let home = vm.home_handle().unwrap();
    let parent_program = meter.insert_program(parent);
    let child_program = meter.insert_program(child);
    let parent_module = meter
        .allocate_module(
            metadata("pkg"),
            parent_id,
            Some(parent_program),
            None,
            ModuleLoadState::Loading,
        )
        .unwrap();
    let parent_program_data = meter.take_program(parent_program).unwrap();
    *parent_module.state.borrow_mut().environment_mut() =
        prepare_environment(&parent_program_data, &mut meter);
    meter.restore_program(parent_program_data);
    meter.register_module(home, parent_module.clone()).unwrap();
    let child_module = meter
        .allocate_module(
            metadata("pkg.util"),
            child_id,
            Some(child_program),
            Some(parent_module.handle),
            ModuleLoadState::Loaded,
        )
        .unwrap();
    let child_program_data = meter.take_program(child_program).unwrap();
    *child_module.state.borrow_mut().environment_mut() =
        prepare_environment(&child_program_data, &mut meter);
    meter.restore_program(child_program_data);
    meter.register_module(home, child_module.clone()).unwrap();

    drop(meter);
    let mut roots = EngineRoots::default();
    roots.add_session(&main, &vm);
    kernel.run_collection(&roots).unwrap();
    assert!(kernel.object(parent_module.handle).is_ok());
    assert!(kernel.object(child_module.handle).is_ok());
    assert_eq!(
        child_module.state.borrow().parent(),
        Some(parent_module.handle)
    );

    let mut meter = kernel.meter(kernel.route(&[root]).unwrap());
    vm.dispose(&mut meter).unwrap();
    main.dispose(&mut meter).unwrap();
    assert!(!meter.is_live(parent_module.handle));
    assert!(!meter.is_live(child_module.handle));
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
}

#[test]
fn root_metadata_has_no_imported_module_identity() {
    let mut kernel = Kernel::default();
    let main = compile(&mut kernel, "value = 1\n", ModuleMetadata::default());
    assert_eq!(main.metadata().logical_path(), "<sericite>");
    assert_eq!(main.metadata().full_name(), None);
    assert_eq!(main.metadata().package(), "");
    let root = kernel.root();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    main.dispose(&mut meter).unwrap();
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
}
