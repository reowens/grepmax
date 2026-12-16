"""Check the public tarball locally. This operation never publishes."""
import hashlib, json, sys, time, urllib.error, urllib.request


def verify(version, expected):
    package = 'grepmax'
    # Avoid cached 404s created before npm finished processing the version.
    # A package carrying both native helpers took about 14 minutes to appear.
    deadline = time.monotonic() + 1800
    endpoint = f'https://registry.npmjs.org/{package}/{version}'
    while True:
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            raise TimeoutError('Registry verification deadline exceeded; publication must not be retried')
        try:
            request_id = f"{time.monotonic_ns()}"
            with urllib.request.urlopen(endpoint + f'?verification={request_id}', timeout=min(20, remaining)) as response:
                metadata = json.load(response)
            if metadata['version'] != version:
                raise ValueError('Registry version differs')
            if metadata['dist']['tarball'] != f'https://registry.npmjs.org/{package}/-/{package}-{version}.tgz':
                raise ValueError('Registry tarball URL differs')
            download = metadata['dist']['tarball'] + f'?verification={request_id}'
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                raise TimeoutError('Registry verification deadline exceeded')
            with urllib.request.urlopen(download, timeout=min(60, remaining)) as response:
                actual = hashlib.sha256(response.read()).hexdigest()
            if actual != expected:
                raise ValueError(f'{package} registry bytes differ: {actual}')
            break
        except urllib.error.HTTPError as error:
            error.close()
            if error.code not in (404, 408, 429, 500, 502, 503, 504):
                raise
            reason = f'HTTP {error.code}'
        except (TimeoutError, urllib.error.URLError, ConnectionError) as error:
            reason = type(error).__name__
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            raise TimeoutError('Registry verification deadline exceeded; publication must not be retried')
        print(f'Registry verification pending ({reason})...', flush=True)
        time.sleep(min(15, remaining))
    return actual


def require_absent(version):
    url = f"https://registry.npmjs.org/grepmax/{version}?check={time.monotonic_ns()}"
    try:
        with urllib.request.urlopen(url, timeout=20):
            raise ValueError("This version is on npm. Verify it locally instead.")
    except urllib.error.HTTPError as error:
        error.close()
        if error.code != 404:
            raise


if __name__ == "__main__":
    version, expected, *options = sys.argv[1:]
    if options == ["--require-absent"]:
        require_absent(version)
    elif not options:
        print(f"Verified grepmax@{version} SHA-256 {verify(version, expected)}")
    else:
        raise ValueError("Unexpected arguments")
