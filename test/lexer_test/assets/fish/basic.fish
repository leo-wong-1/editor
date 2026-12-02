#!/usr/bin/env fish
# c
function greet --argument name
    set -l msg "hi $name $(date) \$x"
    if test -n $argv[1]; and not true
        echo 'it\'s' $msg | cat >> out.txt
    else
        for x in a b
            echo $x
        end
    end
end
set count 2
