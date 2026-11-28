#!/bin/sh
# Writes a JUnit report; with FAIL_TESTS=true one case fails and the step exits 1.
mkdir -p reports
if [ "$FAIL_TESTS" = true ]; then
  cat > reports/unit.xml <<'XML'
<testsuite name="unit" tests="2" failures="1"><testcase classname="app.Math" name="adds"/><testcase classname="app.Math" name="divides"><failure message="expected 2 but was 3">expected 2 but was 3</failure></testcase></testsuite>
XML
  echo "npm test failed: app.Math.divides expected 2 but was 3"
  exit 1
fi
cat > reports/unit.xml <<'XML'
<testsuite name="unit" tests="2" failures="0"><testcase classname="app.Math" name="adds"/><testcase classname="app.Math" name="divides"/></testsuite>
XML
echo "2 tests passed"
