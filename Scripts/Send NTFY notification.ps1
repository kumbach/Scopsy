# Sends a push notification to your phone with https://ntfy.sh
#
# Install the ntfy app on the phone and subscribe to a topic there. Choose a name for it that
# nobody can guess: whoever knows it can read the messages and send some.
#
# The parameters are the topic and the message, such as:
#   my-secret-topic-8231 "The plan of %SCOPENAME% has completed"
#
# Scopsy replaces %SCOPENAME%, %SCOPEIP% and %PCIP% in the parameters.

param(
    [Parameter(Mandatory=$true)]
    [string]$Topic,

    [Parameter(Mandatory=$true)]
    [string]$Message
)

if ($Topic -notmatch '^[-_A-Za-z0-9]{1,64}$') {
    Write-Output 'The topic can only have letters, digits, - and _, and at most 64 of them.'
    exit 1
}

# Older versions of Windows do not offer this by themselves.
[Net.ServicePointManager]::SecurityProtocol =
    [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12

try {
    # As bytes, or only the letters of English would arrive.
    $Body = [Text.Encoding]::UTF8.GetBytes($Message)
    Invoke-RestMethod -Uri "https://ntfy.sh/$Topic" -Method Post -Body $Body `
        -ContentType 'text/plain; charset=utf-8' -TimeoutSec 30 | Out-Null
} catch {
    Write-Output "The notification was not sent: $($_.Exception.Message)"
    exit 1
}
Write-Output "Sent: $Message"
