# Sourced by the Linux x64 fixture drivers before changing scratch state.
# The TypeScript entry verifies the Git pin and compiled reference identity.
: "${GMAX_TS_REFERENCE:?Set GMAX_TS_REFERENCE to the clean prebuilt reference checkout}"
case "$GMAX_TS_REFERENCE" in
  /*) ;;
  *) echo "GMAX_TS_REFERENCE must be absolute" >&2; exit 2 ;;
esac
[ -f "$GMAX_TS_REFERENCE/dist/bin.js" ] || { echo "Missing prebuilt reference CLI" >&2; exit 2; }
# The candidate's ONNX input is independent of the JS driver installation.
ORT="${ORT:-${GMAX_PACKAGE_ROOT:?Set GMAX_PACKAGE_ROOT to the candidate payload or supply ORT}/lib/libonnxruntime.so.1}"
case "$ORT" in
  /*) ;;
  *) echo "ORT must be absolute" >&2; exit 2 ;;
esac
[ -f "$ORT" ] || { echo "Missing candidate ONNX library at $ORT" >&2; exit 2; }
