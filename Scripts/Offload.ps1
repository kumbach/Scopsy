param(
    [Parameter(Mandatory=$true)]
    [string]$Source,

    [Parameter(Mandatory=$true)]
    [string]$Destination
)

$DateFormat = 'yyyy-MM-dd'
$DatedDestination = (Get-Date -Format $DateFormat)

Get-ChildItem -Path $Source -Directory -Recurse |
	Where-Object {
        $_.Name -like "*_sub" 
    } |
    ForEach-Object {

        $RelativePath = $_.FullName.Substring($Source.Length).TrimStart('\')
        $DestFolder = Join-Path $Destination $RelativePath
		
		$DestFolder = Join-Path $DestFolder $DatedDestination

        Write-Host "Copying $($_.FullName) -> $DestFolder"

        robocopy $_.FullName $DestFolder *.fit *.fits /S /R:2 /W:5
    }

robocopy $Source"\darklibrary" $Destination"\darklibrary" /S /R:2 /W:5

Get-ChildItem $Source"\MyWorks" -Directory -Filter "*_photo" |
    ForEach-Object { robocopy $_.FullName $Destination"\MyWorks\$($_.Name)" /E /R:2 /W:5 }

	
Get-ChildItem $Source"\MyWorks" -Directory -Filter "*_video" |
    ForEach-Object { robocopy $_.FullName $Destination"\MyWorks\$($_.Name)" /E /R:2 /W:5 }	
	
Get-ChildItem $Source"\MyWorks" -Directory -Filter "*_timelapse" |
    ForEach-Object { robocopy $_.FullName $Destination"\MyWorks\$($_.Name)" /E /R:2 /W:5 }	