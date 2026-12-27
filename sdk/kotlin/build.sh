#!/usr/bin/env bash
# Builds the Kotlin SDK jar.
#
# The Kotlin facade wraps the Java SDK (sdk/java), so the build compiles the
# Java SDK sources plus the KtJson shim with javac, then compiles the Kotlin
# facade, conformance driver, smoke test and live tests with kotlinc against those
# classes, and finally merges the Java classes into the jar so it is
# self-contained.
#
# Usage (from anywhere):
#     bash sdk/kotlin/build.sh
set -euo pipefail
cd "$(dirname "$0")"

KOTLINC="${KOTLINC:-kotlinc}"
JAVAC="${JAVAC:-javac}"
JAR="${JAR:-jar}"

rm -rf classes
mkdir -p classes

"$JAVAC" -d classes \
  ../java/src/main/java/nanosandbox/*.java \
  src/nanosandbox/KtJson.java \
  ../java/src/test/java/nanosandbox/LiveSupport.java

# Windows checker + provisioner (nanosandbox/*.ps1) ship inside the jar.
cp -R ../java/src/main/resources/. classes/

"$KOTLINC" -cp classes \
  src/nanosandbox/*.kt \
  conformance/Run.kt \
  e2e/*.kt \
  src/test/nanosandbox/SmokeTest.kt \
  -include-runtime -d nanosandbox-sdk-kotlin.jar

"$JAR" uf nanosandbox-sdk-kotlin.jar -C classes .

echo "built nanosandbox-sdk-kotlin.jar"