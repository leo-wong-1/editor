# TODO: keyword in a comment
terraform {
  required_version = ">= 1.5"
}

variable "region" {
  type    = string
  default = "us-east-1"
}

locals {
  tags = { env = "dev", count = 3 }
}

resource "aws_instance" "web" {
  count         = var.enabled ? 2 : 0
  ami           = data.aws_ami.ubuntu.id
  instance_type = "t3.${var.size}"
  tags          = merge(local.tags, { Name = "web-${count.index}" })

  /* block comment */
  lifecycle {
    ignore_changes = [ami]
  }
}

output "ips" {
  value = [for i in aws_instance.web : i.private_ip]
}
