import os


def require_hosted():
    if (os.environ.get("GITHUB_ACTIONS") != "true"
            or os.environ.get("RUNNER_ENVIRONMENT") != "github-hosted"):
        raise SystemExit("FFmpeg comparisons run only in GitHub-hosted CI. Use scripts/check-home locally.")


if __name__ == "__main__":
    require_hosted()
