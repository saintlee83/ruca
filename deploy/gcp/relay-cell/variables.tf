variable "project_id" {
  description = "Explicit GCP project containing the cell, registry, secrets and VPC."
  type        = string
  validation {
    condition     = can(regex("^[a-z][a-z0-9-]{4,28}[a-z0-9]$", var.project_id))
    error_message = "Supply a Google Cloud project ID."
  }
}
variable "region" {
  type = string
  validation {
    condition     = contains(["us-central1", "asia-east2"], var.region)
    error_message = "The current Rust director and cell support us-central1 and asia-east2."
  }
}
variable "zone" { type = string }
variable "network" {
  type = string
  validation {
    condition     = can(regex("^[a-z]([-a-z0-9]{0,61}[a-z0-9])?$", var.network))
    error_message = "Supply a resource name in the selected project."
  }
}
variable "subnetwork" {
  type = string
  validation {
    condition     = can(regex("^[a-z]([-a-z0-9]{0,61}[a-z0-9])?$", var.subnetwork))
    error_message = "Supply a resource name in the selected project."
  }
}
variable "cell_id" {
  type = string
  validation {
    condition     = can(regex("^[a-z]([a-z0-9-]{0,18}[a-z0-9])?$", var.cell_id))
    error_message = "Choose a 1–20 character lowercase cell ID."
  }
}
variable "hostname" {
  description = "Public DNS hostname appearing in the cell TLS certificate."
  type        = string
  validation {
    condition     = length(var.hostname) <= 253 && alltrue([for label in split(".", var.hostname) : length(label) <= 63]) && can(regex("^[a-z0-9]([a-z0-9-]*[a-z0-9])?(\\.[a-z0-9]([a-z0-9-]*[a-z0-9])?)+$", var.hostname))
    error_message = "Supply a DNS hostname without a scheme, port or path."
  }
}
variable "allowed_ipv4_cidrs" {
  description = "Explicit source networks for direct TLS and WebSockets on TCP 443."
  type        = set(string)
  validation {
    condition     = length(var.allowed_ipv4_cidrs) > 0 && alltrue([for cidr in var.allowed_ipv4_cidrs : can(cidrnetmask(cidr))])
    error_message = "Supply at least one IPv4 CIDR."
  }
}
variable "debian_image" {
  description = "Pinned official Debian 12 amd64 image name, e.g. debian-12-bookworm-vYYYYMMDD."
  type        = string
  validation {
    condition     = can(regex("^debian-12-bookworm-v[0-9]{8}$", var.debian_image))
    error_message = "Choose a specific dated Debian 12 image."
  }
}
variable "artifact_repository" {
  description = "Existing Docker Artifact Registry repository in the selected project and region."
  type        = string
  validation {
    condition     = can(regex("^[a-z]([a-z0-9-]*[a-z0-9])?$", var.artifact_repository))
    error_message = "Supply the Artifact Registry repository name."
  }
}
variable "image_name" {
  type = string
  validation {
    condition     = can(regex("^[a-z0-9]+(([.]|_{1,2}|-+)[a-z0-9]+)*(/[a-z0-9]+(([.]|_{1,2}|-+)[a-z0-9]+)*)*$", var.image_name))
    error_message = "Supply an image name or path within the selected repository."
  }
}
variable "image_digest" {
  type = string
  validation {
    condition     = can(regex("^sha256:[a-f0-9]{64}$", var.image_digest))
    error_message = "A full lowercase sha256 digest is required."
  }
}
variable "host_jwt_issuer" {
  type = string
  validation {
    condition     = can(regex("^https://[^[:space:]]+$", var.host_jwt_issuer))
    error_message = "Supply the exact HTTPS issuer used by host-control JWTs."
  }
}
variable "host_jwt_audience" {
  type = string
  validation {
    condition     = length(trimspace(var.host_jwt_audience)) > 0 && !can(regex("[[:cntrl:]]", var.host_jwt_audience))
    error_message = "Supply a nonempty issuer audience."
  }
}
variable "secret_versions" {
  description = "Existing Secret Manager secret name and numeric version as NAME/versions/N. Values are fetched only on the VM."
  type = object({
    jwks        = string
    director    = string
    certificate = string
    private_key = string
  })
  validation {
    condition     = alltrue([for ref in var.secret_versions : can(regex("^[a-zA-Z0-9_-]{1,255}/versions/[1-9][0-9]*$", ref))])
    error_message = "Pin each secret to NAME/versions/N."
  }
}

variable "director_hostname" {
  description = "Existing director hostname. The cell hostname must be a subdomain to also serve regional probes."
  type        = string
}
