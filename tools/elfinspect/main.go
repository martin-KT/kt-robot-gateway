// Command elfinspect emits the deterministic executable ELF contract used by robot_driver packaging.
package main

import (
	"debug/elf"
	"encoding/json"
	"fmt"
	"os"
	"sort"
	"strconv"
	"strings"
)

type report struct {
	Class         string   `json:"class"`
	Machine       string   `json:"machine"`
	Type          string   `json:"type"`
	Needed        []string `json:"needed"`
	RPath         []string `json:"rpath"`
	RunPath       []string `json:"runpath"`
	GLIBCVersions []string `json:"glibcVersions"`
	MinimumGLIBC  string   `json:"minimumGlibc"`
}

func versionParts(value string) ([]int, error) {
	value = strings.TrimPrefix(value, "GLIBC_")
	parts := strings.Split(value, ".")
	result := make([]int, len(parts))
	for index, part := range parts {
		number, err := strconv.Atoi(part)
		if err != nil {
			return nil, fmt.Errorf("invalid GLIBC version %q", value)
		}
		result[index] = number
	}
	return result, nil
}

func versionLess(left, right string) bool {
	leftParts, _ := versionParts(left)
	rightParts, _ := versionParts(right)
	length := len(leftParts)
	if len(rightParts) > length {
		length = len(rightParts)
	}
	for index := 0; index < length; index++ {
		var leftPart, rightPart int
		if index < len(leftParts) {
			leftPart = leftParts[index]
		}
		if index < len(rightParts) {
			rightPart = rightParts[index]
		}
		if leftPart != rightPart {
			return leftPart < rightPart
		}
	}
	return false
}

func inspect(path string) (report, error) {
	file, err := elf.Open(path)
	if err != nil {
		return report{}, err
	}
	defer file.Close()

	needed, err := file.ImportedLibraries()
	if err != nil {
		return report{}, err
	}
	sort.Strings(needed)
	rpath, err := file.DynString(elf.DT_RPATH)
	if err != nil {
		return report{}, err
	}
	runpath, err := file.DynString(elf.DT_RUNPATH)
	if err != nil {
		return report{}, err
	}
	if rpath == nil {
		rpath = []string{}
	}
	if runpath == nil {
		runpath = []string{}
	}
	sort.Strings(rpath)
	sort.Strings(runpath)

	versionNeeds, err := file.DynamicVersionNeeds()
	if err != nil {
		return report{}, err
	}
	seen := make(map[string]bool)
	versions := make([]string, 0)
	for _, need := range versionNeeds {
		for _, dependency := range need.Needs {
			if !strings.HasPrefix(dependency.Dep, "GLIBC_") || seen[dependency.Dep] {
				continue
			}
			if _, err := versionParts(dependency.Dep); err != nil {
				return report{}, err
			}
			seen[dependency.Dep] = true
			versions = append(versions, dependency.Dep)
		}
	}
	sort.Slice(versions, func(left, right int) bool { return versionLess(versions[left], versions[right]) })
	minimum := ""
	if len(versions) > 0 {
		minimum = strings.TrimPrefix(versions[len(versions)-1], "GLIBC_")
	}
	return report{
		Class: file.Class.String(), Machine: file.Machine.String(), Type: file.Type.String(),
		Needed: needed, RPath: rpath, RunPath: runpath,
		GLIBCVersions: versions, MinimumGLIBC: minimum,
	}, nil
}

func main() {
	if len(os.Args) != 2 {
		fmt.Fprintln(os.Stderr, "usage: elfinspect FILE")
		os.Exit(2)
	}
	report, err := inspect(os.Args[1])
	if err != nil {
		fmt.Fprintln(os.Stderr, err)
		os.Exit(1)
	}
	encoder := json.NewEncoder(os.Stdout)
	encoder.SetEscapeHTML(false)
	encoder.SetIndent("", "  ")
	if err := encoder.Encode(report); err != nil {
		fmt.Fprintln(os.Stderr, err)
		os.Exit(1)
	}
}
