# Keep this loader ASCII so it can be read before the shell switches to UTF-8.
# Native stdout/stderr and text piped into an executable use separate settings.
if ([Environment]::OSVersion.Platform -eq [PlatformID]::Win32NT) {
    if ([Console]::OutputEncoding.CodePage -ne 65001) {
        [Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)
    }
    if ([Console]::InputEncoding.CodePage -ne 65001) {
        [Console]::InputEncoding = [Text.UTF8Encoding]::new($false)
    }
    if ($OutputEncoding -isnot [Text.Encoding] -or $OutputEncoding.CodePage -ne 65001 -or $OutputEncoding.GetPreamble().Length) {
        $OutputEncoding = [Text.UTF8Encoding]::new($false)
    }
}

$script:AFDATA_SHELL_API_VERSION = 1
$script:AFDATA_OUTPUT = if ($env:AFDATA_OUTPUT) { $env:AFDATA_OUTPUT } else { 'json' }
$script:AFDATA_OUTPUT_TO = if ($env:AFDATA_OUTPUT_TO) { $env:AFDATA_OUTPUT_TO } else { 'split' }

function _AfdataBin {
    if ($env:AFDATA_BIN) { return $env:AFDATA_BIN }
    return 'afdata'
}

function Invoke-Afdata {
    $exe = _AfdataBin
    $PSNativeCommandUseErrorActionPreference = $false
    if ($MyInvocation.ExpectingInput) {
        $input | & $exe @args
    } else {
        & $exe @args
    }
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
}

function _AfdataEmit {
    param([string]$Kind, [object[]]$Rest, [bool]$Piped, [object]$Stdin)
    $exe = _AfdataBin
    $PSNativeCommandUseErrorActionPreference = $false
    if ($Piped) {
        $Stdin | & $exe emit $Kind --output $script:AFDATA_OUTPUT --output-to $script:AFDATA_OUTPUT_TO @Rest
    } else {
        & $exe emit $Kind --output $script:AFDATA_OUTPUT --output-to $script:AFDATA_OUTPUT_TO @Rest
    }
    if ($Kind -ceq 'error') { exit 1 }
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
}

function Write-AfdataLog {
    _AfdataEmit 'log' $args $MyInvocation.ExpectingInput $input
}

function Write-AfdataProgress {
    _AfdataEmit 'progress' $args $MyInvocation.ExpectingInput $input
}

function Write-AfdataData {
    _AfdataEmit 'data' $args $MyInvocation.ExpectingInput $input
}

function Write-AfdataResult {
    _AfdataEmit 'result' $args $MyInvocation.ExpectingInput $input
}

function Write-AfdataError {
    _AfdataEmit 'error' $args $MyInvocation.ExpectingInput $input
}

function Invoke-AfdataStep {
    $exe = _AfdataBin
    $PSNativeCommandUseErrorActionPreference = $false
    if ($MyInvocation.ExpectingInput) {
        $input | & $exe shell step --output $script:AFDATA_OUTPUT --output-to $script:AFDATA_OUTPUT_TO -- @args
    } else {
        & $exe shell step --output $script:AFDATA_OUTPUT --output-to $script:AFDATA_OUTPUT_TO -- @args
    }
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
}

function Test-Afdata {
    $exe = _AfdataBin
    $PSNativeCommandUseErrorActionPreference = $false
    $cmd = @('bool') + $args
    if ($args.Length -gt 0) { $cmd += '--raw' }
    if ($script:AFDATA_OUTPUT_TO -ceq 'stdout') {
        $captured = if ($MyInvocation.ExpectingInput) {
            $input | & $exe @cmd 2>&1
        } else {
            & $exe @cmd 2>&1
        }
        $rc = $LASTEXITCODE
        $errLines = @($captured | Where-Object { $_ -is [System.Management.Automation.ErrorRecord] } | ForEach-Object { $_.ToString() })
        if ($errLines.Count -gt 0) {
            [Console]::Out.WriteLine(($errLines -join "`n"))
        }
        $answer = @($captured | Where-Object { $_ -isnot [System.Management.Automation.ErrorRecord] }) -join "`n"
        if ($rc -ne 0 -or $answer -cnotin 'true','false') { exit 1 }
        return ($answer -ceq 'true')
    }
    $answer = if ($MyInvocation.ExpectingInput) {
        $input | & $exe @cmd
    } else {
        & $exe @cmd
    }
    if ($LASTEXITCODE -ne 0 -or $answer -isnot [string] -or $answer -cnotin 'true','false') { exit 1 }
    return ($answer -ceq 'true')
}

# Resolve script argv against a JSON, YAML, or TOML spec (full cli-spec-v3
# registry or compact script spec). On --help/--version/--docs, prints the
# rendered text and exits 0. On usage or spec error, exits 1 (stderr already
# carries the structured error event). On success, updates AFDATA_OUTPUT and
# AFDATA_OUTPUT_TO when the resolved shape uses protocol output, and returns a
# typed object whose .Json holds the standard protocol `result` event line.
function Resolve-AfdataArgs {
    param(
        [string]$Spec,
        [string]$SpecFile,
        [string]$SpecFormat,
        [switch]$ReadSources,
        [string[]]$Argv = @()
    )
    $exe = _AfdataBin
    $cmd = [System.Collections.Generic.List[string]]::new()
    $cmd.Add('cli')
    $cmd.Add('resolve')
    $hasSpecFile = $PSBoundParameters.ContainsKey('SpecFile')
    $hasSpec = $PSBoundParameters.ContainsKey('Spec')
    if ($hasSpecFile) {
        $cmd.Add('--spec-file')
        $cmd.Add($SpecFile)
    }
    if ($hasSpec) {
        $cmd.Add('--spec')
        $cmd.Add($Spec)
    }
    if (-not $hasSpecFile -and -not $hasSpec) {
        Write-AfdataError 'cli_error' 'Resolve-AfdataArgs requires -Spec or -SpecFile'
    }
    if ($PSBoundParameters.ContainsKey('SpecFormat')) {
        $cmd.Add('--spec-format')
        $cmd.Add($SpecFormat)
    }
    if ($ReadSources) {
        $cmd.Add('--read-sources')
    }
    if ($script:AFDATA_OUTPUT) {
        $cmd.Add('--default-output')
        $cmd.Add($script:AFDATA_OUTPUT)
    }
    if ($script:AFDATA_OUTPUT_TO) {
        $cmd.Add('--default-output-to')
        $cmd.Add($script:AFDATA_OUTPUT_TO)
    }
    $cmd.Add('--')
    foreach ($a in $Argv) {
        $cmd.Add($a)
    }

    $PSNativeCommandUseErrorActionPreference = $false
    $raw = if ($MyInvocation.ExpectingInput) {
        ($input | & $exe @cmd) -join "`n"
    } else {
        (& $exe @cmd) -join "`n"
    }
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
    $parsed = $raw | ConvertFrom-Json
    $res = $parsed.result
    if ($res.outcome -ceq 'text') {
        if ($res.output.destination -ceq 'stderr') {
            [Console]::Error.Write($res.text)
        } else {
            [Console]::Out.Write($res.text)
        }
        exit 0
    }
    if ($res.output.format) { $script:AFDATA_OUTPUT = $res.output.format }
    if ($res.output.destination) { $script:AFDATA_OUTPUT_TO = $res.output.destination }
    return [pscustomobject]@{
        ActionId      = $res.action_id
        CommandPath   = $res.command_path
        CombinationId = $res.combination_id
        Values        = $res.values
        ArgumentOrder = $res.argument_order
        Output        = $res.output
        Json          = $raw
    }
}
