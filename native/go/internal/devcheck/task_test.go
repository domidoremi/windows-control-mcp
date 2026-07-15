package devcheck

import "testing"

func TestDefaultTaskDefinitionsContract(t *testing.T) {
	definitions := DefaultTaskDefinitions()
	if len(definitions) != 53 {
		t.Fatalf("task count = %d, want 53", len(definitions))
	}
	seen := map[string]bool{}
	for _, definition := range definitions {
		if definition.ID == "" || definition.Executable == "" || len(definition.Args) == 0 || validationResourceClassRanks[definition.ResourceClass] == 0 {
			t.Fatalf("invalid task definition: %#v", definition)
		}
		if seen[definition.ID] {
			t.Fatalf("duplicate task id: %s", definition.ID)
		}
		seen[definition.ID] = true
	}
	for _, id := range []string{"build", "test", "smoke", "install:dev", "check:lightweight", "check:all"} {
		if !seen[id] {
			t.Fatalf("required task missing: %s", id)
		}
	}
}

func TestTaskDefinitionByIDUsesStructuredGoCommand(t *testing.T) {
	definition, ok := TaskDefinitionByID("check:provider-host-contract")
	if !ok {
		t.Fatal("check:provider-host-contract task missing")
	}
	if definition.Executable != "go" {
		t.Fatalf("executable = %q, want go", definition.Executable)
	}
	want := []string{"-C", "native\\go", "run", "./cmd/windows-control-dev", "provider-host-contract-check"}
	if len(definition.Args) != len(want) {
		t.Fatalf("args = %#v, want %#v", definition.Args, want)
	}
	for index := range want {
		if definition.Args[index] != want[index] {
			t.Fatalf("args = %#v, want %#v", definition.Args, want)
		}
	}
}

func TestSmokeTaskBuildsStableExecutableBeforeRunning(t *testing.T) {
	definition, ok := TaskDefinitionByID("smoke:uia-action")
	if !ok {
		t.Fatal("smoke:uia-action task missing")
	}
	want := []string{"-C", "native\\go", "run", "./cmd/windows-control-dev", "smoke-run", "uia-action"}
	if definition.Executable != "go" || len(definition.Args) != len(want) {
		t.Fatalf("definition = %#v, want go %#v", definition, want)
	}
	for index := range want {
		if definition.Args[index] != want[index] {
			t.Fatalf("args = %#v, want %#v", definition.Args, want)
		}
	}
}

func TestTaskDefinitionByIDRejectsUnknownTask(t *testing.T) {
	if _, ok := TaskDefinitionByID("missing-task"); ok {
		t.Fatal("unknown task should not resolve")
	}
}
