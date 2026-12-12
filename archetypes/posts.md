+++
id = '{{ substr (sha256 (printf "%s:%d" .File.Path now.UnixNano)) 0 12 }}'
title = '{{ replace .File.ContentBaseName "-" " " | title }}'
date = '{{ .Date }}'
description = ''
draft = true
+++
